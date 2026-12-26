#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Connection profiles CRUD — stored in KV (``profile:{id}`` keys).

Routes handled by entry.py (global, not per-session DO):
  GET    /api/profiles              — list own + shared profiles of the caller's tenant
  GET    /api/profiles/{id}         — get one profile
  POST   /api/profiles              — create profile
  PUT    /api/profiles/{id}         — update mutable fields
  DELETE /api/profiles/{id}         — delete profile
  POST   /api/profiles/{id}/connect — create session from profile
"""

from __future__ import annotations

import json
import time
import uuid
from typing import TYPE_CHECKING, Any

from provide.uterm.cloudflare.api._body import body_problem, read_json_or_default
from provide.uterm.cloudflare.auth.access import belongs, may_make_sessions, owns, runs_the_deployment

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from provide.uterm.cloudflare.cf_types import json_response
    from provide.uterm.cloudflare.state.registry import kv_keys, kv_text

    from provide.uterm.server.bridge.identity import Principal
else:
    try:
        from provide.uterm.cloudflare.cf_types import json_response
        from provide.uterm.cloudflare.state.registry import kv_keys, kv_text
    except ImportError:  # pragma: no cover
        from cf_types import json_response  # type: ignore[import-not-found,no-redef]
        from state.registry import kv_keys, kv_text  # type: ignore[import-not-found,no-redef]

_KEY_PREFIX = "profile:"
_MUTABLE_FIELDS = {
    "name": "string",
    "host": "string",
    "port": "port",
    "username": "string",
    "tags": "strings",
    "input_mode": "string",
    "recording_enabled": "flag",
    "visibility": "string",
}
_FIELDS = {"connector_type": "string", **_MUTABLE_FIELDS}
_CONNECTOR_TYPES = frozenset({"ssh", "telnet", "websocket", "ushell", "shell"})


async def route_profiles(
    request: object,
    env: object,
    path: str,
    method: str,
    principal: Principal,
) -> object:
    """Dispatch /api/profiles routes.  *principal* is whoever signed in.

    A shell of the edge is for admins, so a profile of one is there for nobody else.
    """
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return json_response({"error": "SESSION_REGISTRY not configured"}, status=500)

    # POST /api/profiles (create)
    if path == "/api/profiles" and method == "POST":
        return await _create(request, kv, principal)

    # GET /api/profiles (list)
    if path == "/api/profiles" and method == "GET":
        return await _list(kv, principal)

    # /api/profiles/{id}[/connect]
    parts = path.removeprefix("/api/profiles/").split("/", 1)
    pid = parts[0] if parts else ""
    sub = parts[1] if len(parts) > 1 else ""

    if not pid:
        return json_response({"error": "not_found"}, status=404)

    if sub == "connect" and method == "POST":
        return await _connect(request, env, kv, pid, principal)
    if sub == "" and method == "GET":
        return await _get(kv, pid, principal)
    if sub == "" and method == "PUT":
        return await _update(request, kv, pid, principal)
    if sub == "" and method == "DELETE":
        return await _delete(kv, pid, principal)

    return json_response({"error": "not_found"}, status=404)


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


async def _load(kv: object, key: str) -> dict[str, Any] | None:
    """The profile under *key*. One that cannot be read is one that is not there."""
    try:
        decoded = loads(await kv_text(kv, key) or "null")
    except ValueError:
        return None
    return decoded if isinstance(decoded, dict) else None


async def _kv_get_profile(kv: object, pid: str) -> dict[str, Any] | None:
    return await _load(kv, f"{_KEY_PREFIX}{pid}")


async def _kv_put_profile(kv: object, profile: dict[str, Any]) -> None:
    await kv.put(f"{_KEY_PREFIX}{profile['profile_id']}", json.dumps(profile, ensure_ascii=True))  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]


async def _find(kv: object, pid: str, principal: Principal) -> dict[str, Any] | None:
    """The profile of that id. One of another tenant is one that is not there."""
    profile = await _kv_get_profile(kv, pid)
    return profile if profile is not None and belongs(principal, profile) else None


def _may_use(profile: dict[str, Any], principal: Principal) -> bool:
    return profile.get("connector_type") != "ushell" or runs_the_deployment(principal)


def _can_access(profile: dict[str, Any], principal: Principal) -> bool:
    is_shared = profile.get("visibility") == "shared" and belongs(principal, profile)
    return _can_change(profile, principal) or (is_shared and _may_use(profile, principal))


def _can_change(profile: dict[str, Any], principal: Principal) -> bool:
    """Whether they own the profile, or are an admin of its tenant."""
    is_theirs = owns(principal, profile) or ("admin" in principal.roles and belongs(principal, profile))
    return is_theirs and _may_use(profile, principal)


# ---------------------------------------------------------------------------
# Handlers
# ---------------------------------------------------------------------------


async def _list(kv: object, principal: Principal) -> object:
    profiles = []
    for key in await kv_keys(kv, _KEY_PREFIX):
        p = await _load(kv, key)
        if p is not None and _can_access(p, principal):
            profiles.append(p)
    return json_response(profiles)


async def _get(kv: object, pid: str, principal: Principal) -> object:
    p = await _find(kv, pid, principal)
    if p is None:
        return json_response({"detail": f"unknown profile: {pid}"}, status=404)
    if not _can_access(p, principal):
        return json_response({"detail": "insufficient privileges"}, status=403)
    return json_response(p)


async def _create(request: object, kv: object, principal: Principal) -> object:
    body = await read_json_or_default(request)
    problem = body_problem(body, _FIELDS)
    if problem is not None:
        return json_response({"detail": problem}, status=422)
    now = time.time()
    ct = body.get("connector_type") or "ssh"
    if ct not in _CONNECTOR_TYPES:
        return json_response({"detail": f"invalid connector_type: {ct}"}, status=422)
    if not may_make_sessions(principal) or (ct == "ushell" and not runs_the_deployment(principal)):
        return json_response({"detail": "insufficient privileges"}, status=403)
    profile = {
        "profile_id": f"profile-{uuid.uuid4().hex[:12]}",
        "owner": principal.subject_id,
        "tenant_id": principal.tenant_id,
        "name": body.get("name") or "Unnamed",
        "connector_type": ct,
        "host": body.get("host"),
        "port": body.get("port"),
        "username": body.get("username"),
        "tags": body.get("tags") or [],
        "input_mode": body.get("input_mode") or "open",
        "recording_enabled": bool(body.get("recording_enabled")),
        "visibility": body.get("visibility") or "private",
        "created_at": now,
        "updated_at": now,
    }
    await _kv_put_profile(kv, profile)
    return json_response(profile)


async def _update(request: object, kv: object, pid: str, principal: Principal) -> object:
    p = await _find(kv, pid, principal)
    if p is None:
        return json_response({"detail": f"unknown profile: {pid}"}, status=404)
    if not _can_change(p, principal):
        return json_response({"detail": "insufficient privileges"}, status=403)
    body = await read_json_or_default(request)
    problem = body_problem(body, _FIELDS)
    if problem is not None:
        return json_response({"detail": problem}, status=422)
    for key in _MUTABLE_FIELDS:
        if key in body:
            p[key] = body[key]
    p["updated_at"] = time.time()
    await _kv_put_profile(kv, p)
    return json_response(p)


async def _delete(kv: object, pid: str, principal: Principal) -> object:
    p = await _find(kv, pid, principal)
    if p is None:
        return json_response({"detail": f"unknown profile: {pid}"}, status=404)
    if not _can_change(p, principal):
        return json_response({"detail": "insufficient privileges"}, status=403)
    await kv.delete(f"{_KEY_PREFIX}{pid}")  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
    return json_response({"ok": True})


async def _connect(
    request: object,
    env: object,
    kv: object,
    pid: str,
    principal: Principal,
) -> object:
    p = await _find(kv, pid, principal)
    if p is None:
        return json_response({"detail": f"unknown profile: {pid}"}, status=404)
    if not _can_access(p, principal) or not may_make_sessions(principal):
        return json_response({"detail": "insufficient privileges"}, status=403)
    # The only field the FastAPI route takes from the body is ``password``, and
    # credentials must never be persisted to KV (see the connector_config note
    # below), so it is not looked at.
    problem = body_problem(await read_json_or_default(request), {})
    if problem is not None:
        return json_response({"detail": problem}, status=422)
    # Build session entry (same shape as /api/connect)
    import json as _json

    ct = str(p.get("connector_type") or "shell")
    prefix = "ushell" if ct == "ushell" else "connect"
    session_id = f"{prefix}-{uuid.uuid4().hex[:12]}"
    connector_config: dict[str, Any] = {}
    if p.get("host"):
        connector_config["host"] = p["host"]
    if p.get("port"):
        connector_config["port"] = p["port"]
    if p.get("username"):
        connector_config["username"] = p["username"]
    # Password is intentionally excluded from KV storage (credentials must not be persisted).
    # The DO runtime receives the password through the initial worker connection handshake.
    entry = {
        "session_id": session_id,
        "display_name": str(p.get("name") or session_id),
        "created_at": time.time(),
        "connector_type": ct,
        "connector_config": connector_config,
        "lifecycle_state": "waiting",
        "input_mode": str(p.get("input_mode") or "open"),
        "connected": False,
        "auto_start": False,
        "tags": list(p.get("tags") or []),
        "recording_enabled": bool(p.get("recording_enabled")),
        "recording_available": False,
        "owner": principal.subject_id,
        "tenant_id": principal.tenant_id,
        "visibility": "private",
        "last_error": None,
    }
    session_kv = getattr(env, "SESSION_REGISTRY", None)
    if session_kv is None:
        return json_response({"error": "SESSION_REGISTRY not configured"}, status=500)
    await session_kv.put(f"session:{session_id}", _json.dumps({**entry, "hijacked": False}))
    return json_response({**entry, "url": f"/app/session/{session_id}"})
