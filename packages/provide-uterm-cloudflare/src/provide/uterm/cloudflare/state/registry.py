"""Fleet-wide session registry backed by Cloudflare KV.

Each Durable Object instance writes its session status to KV under the key
``session:{worker_id}``.  The Default Worker reads the full list from KV to
serve ``GET /api/sessions`` with fleet-wide scope.

KV is eventually consistent; the data returned by list/get may be up to ~60s
stale for the global network, but <1s for requests routed to the same colo.
"""

from __future__ import annotations

import json
import logging
from typing import TYPE_CHECKING, Any

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from collections.abc import Mapping

logger = logging.getLogger(__name__)

SESSION_KEY_PREFIX = "session:"
KV_REFRESH_S = 60  # alarm reschedule interval for KV heartbeat (exported)


def is_described(entry: Mapping[str, Any]) -> bool:
    """Whether somebody said what a session is, and who may see it.

    Whoever creates a session does. A worker that merely connects does not.
    """
    return bool(entry.get("visibility"))


def is_of_another(entry: Mapping[str, Any], session: Mapping[str, Any]) -> bool:
    """Whether an entry describes a session of another tenant than *session*, both of which are described.

    The id of a login says who and where, so it can be used again.
    """
    return is_described(entry) and is_described(session) and entry.get("tenant_id") != session.get("tenant_id")


def is_outdated(entry: dict[str, Any], credentials_at: float) -> bool:
    """Whether an entry is from before the tunnel's tokens were changed at *credentials_at*.

    The registry shows for up to a minute what was there before. Whoever writes
    such an entry back brings revoked tokens back to life.
    """
    return bool(entry) and float(entry.get("credentials_at") or 0.0) < credentials_at


async def kv_text(kv: Any, key: str) -> str | None:
    """What is stored under *key*, or ``None``.

    At the edge a key that is not there gives JavaScript's ``null``, which is an
    object of its own in Python and not ``None``. It is only falsy.
    """
    raw = await kv.get(key)
    return str(raw) if raw else None


async def kv_keys(kv: Any, prefix: str) -> list[str]:
    """Every key that starts with *prefix*. The registry hands out a thousand at a time."""
    keys: list[str] = []
    page = await kv.list(prefix=prefix)
    while True:
        keys += [str(key.name) for key in page.keys]
        if getattr(page, "list_complete", True):
            return keys
        page = await kv.list(prefix=prefix, cursor=page.cursor)


async def update_kv_session(
    env: Any,
    worker_id: str,
    *,
    connected: bool | None,
    hijacked: bool = False,
    input_mode: str = "hijack",
    recording_enabled: bool = True,
    recording_available: bool = False,
    meta: dict[str, Any] | None = None,
    credentials_at: float = 0.0,
) -> bool:
    """Write to the KV registry where this DO's session stands.

    The entry outlives the worker's connection: the digests of a tunnel's tokens
    are in it, and its agent comes back with one. Only what is there for nothing
    but that connection goes with it. An entry that is gone when the worker
    leaves was deleted, and is not written again.

    What the session is goes along only if *meta* is a description. A runtime
    that did not learn what the session is must not write its assumption over
    the entry of whoever created it.

    The answer is whether that is all: it has to be said again later when the
    registry cannot be read, or not written, or shows an entry from before
    *credentials_at* or the one of another tenant's session that had the id.

    Safe to call from a DO — does nothing if the KV binding is absent (e.g.
    in unit tests or when the registry feature is not configured).
    """
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return True
    key = f"{SESSION_KEY_PREFIX}{worker_id}"
    existing = await read_entry(kv, key)
    if existing is None or is_outdated(existing, credentials_at) or is_of_another(existing, meta or {}):
        return False
    if connected is False and not existing:
        return True
    m = meta or {}
    if connected is False and not (is_described(m) or is_described(existing) or _LIST_REDACT_KEYS & existing.keys()):
        await delete_kv_session(env, worker_id)
        return True
    if connected is None:
        connected = bool(existing.get("connected", False))
    status: dict[str, Any] = {
        "session_id": worker_id,
        "lifecycle_state": "running" if connected else "stopped",
        "input_mode": input_mode,
        "connected": connected,
        "auto_start": False,
        "recording_enabled": recording_enabled,
        "recording_available": recording_available,
        "last_error": None,
        "hijacked": hijacked,
    }
    description: dict[str, Any] = {
        "display_name": m.get("display_name") or worker_id,
        "created_at": m.get("created_at") or 0.0,
        "connector_type": m.get("connector_type") or "unknown",
        "tags": m.get("tags") or [],
    }
    if is_described(m):
        status |= {
            **description,
            "owner": m.get("owner"),
            "tenant_id": m.get("tenant_id"),
            "visibility": m["visibility"],
        }
    else:
        status = {**description, **existing, **status}
    # Read-modify-write: merge the status fields OVER the existing entry instead
    # of blind-overwriting it. The tunnel API stores credential hashes, the
    # ``revoked`` flag, expiry, and one-time invites in this same ``session:{id}``
    # key, and the DO's ``_ensure_entry`` re-reads it on a 60s TTL — so a
    # blind ``put`` here nulled tunnel/share/control auth ~60s after every worker
    # (re)connect. Merging preserves those fields (create/revoke/rotate remain
    # authoritative); a revoked entry keeps its null hashes + ``revoked`` flag.
    status = {**existing, **status}
    if status == existing:
        # An alarm asks for this every minute, and a write costs more than a read.
        return True
    try:
        # Note: do NOT pass expirationTtl as a keyword argument — CF Python Workers
        # (Pyodide) cannot map Python kwargs to the JS options object for KV.put().
        # Entries are deleted with their session.
        await kv.put(key, json.dumps(status, ensure_ascii=True))
    except Exception as exc:
        logger.debug("kv put %s failed: %s", key, exc)
        return False
    return True


async def read_entry(kv: Any, key: str) -> dict[str, Any] | None:
    """Return the existing KV entry, ``{}`` if there is none, or ``None``.

    Used by :func:`update_kv_session` to merge status over the prior entry
    without losing tunnel credential/lifecycle fields. While the registry fails
    (``None``) nothing may be written, for those fields would be gone; the next
    alarm writes the status. A document that is corrupt has none to lose.
    """
    try:
        raw = await kv_text(kv, key)
    except Exception as exc:
        logger.warning("kv get %s failed, its status is not written: %s", key, exc)
        return None
    if raw is None:
        return {}
    try:
        data = loads(raw)
    except (json.JSONDecodeError, TypeError):
        return {}
    return data if isinstance(data, dict) else {}


async def get_kv_session(env: Any, worker_id: str) -> dict[str, Any] | None:
    """Return a single session entry from KV, or None if absent or KV is unconfigured."""
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return None
    key = f"{SESSION_KEY_PREFIX}{worker_id}"
    try:
        raw = await kv_text(kv, key)
        return loads(raw) if raw is not None else None
    except Exception as exc:
        logger.debug("kv get %s failed: %s", key, exc)
        return None


async def entry_has_digest_of(env: object, session_id: str, secret: str, digests: tuple[str, ...]) -> bool:
    """Whether a session's entry has the digest of *secret*, or cannot be read.

    An entry that is there and does not have it says no. A registry that fails
    says nothing, and the session's object goes by what it knew last.
    """
    from provide.uterm.tunnel.token_hash import verify_token

    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return False
    try:
        raw = await kv_text(kv, f"session:{session_id}")
        entry: Any = loads(raw) if raw is not None else {}
    except Exception:
        return True
    return isinstance(entry, dict) and any(verify_token(secret, str(entry.get(name) or "")) for name in digests)


async def delete_kv_session(env: Any, worker_id: str) -> None:
    """Delete a session entry from the KV registry.

    Safe to call from the Default Worker.  Does nothing if the KV binding is
    absent or the key does not exist.
    """
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return
    key = f"{SESSION_KEY_PREFIX}{worker_id}"
    try:
        await kv.delete(key)
    except Exception as exc:
        logger.debug("kv delete %s failed: %s", key, exc)


# Fields that must never appear on the public fleet list API (tokens, hashes,
# invite secrets). Internal KV may still store them for tunnel bootstrap.
_LIST_REDACT_KEYS = frozenset(
    {
        "share_invite_token",
        "control_invite_token",
        "share_token",
        "control_token",
        "worker_token",
        "worker_token_hash",
        "share_token_hash",
        "control_token_hash",
        "share_invite_hash",
        "control_invite_hash",
    }
)


def _public_session_row(entry: dict[str, Any]) -> dict[str, Any]:
    """Project a KV session document to a public list/get DTO.

    A session that nobody described is of no tenant, and an admin's only.
    """
    return {"owner": None, "tenant_id": None, "visibility": "private"} | {
        k: v for k, v in entry.items() if k not in _LIST_REDACT_KEYS
    }


async def list_kv_sessions(env: Any) -> list[dict[str, Any]]:
    """Return all session entries from the KV registry (public fields only).

    Returns an empty list if the KV binding is not configured. Token material
    and invite secrets are stripped so fleet listing cannot leak long-lived
    tunnel credentials during the invite window.
    """
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return []
    try:
        keys = await kv_keys(kv, SESSION_KEY_PREFIX)
    except Exception as exc:
        logger.warning("kv list failed: %s", exc)
        return []

    sessions: list[dict[str, Any]] = []
    for key_name in keys:
        try:
            raw = await kv_text(kv, key_name)
            if raw is not None:
                entry = loads(raw)
                if isinstance(entry, dict):
                    sessions.append(_public_session_row(entry))
        except Exception as exc:
            logger.debug("kv get %s failed: %s", key_name, exc)
    return sessions
