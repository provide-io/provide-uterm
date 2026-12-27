#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tunnel API helpers for the Default Worker entry point."""

from __future__ import annotations

import json
import secrets
import time
import uuid
from typing import TYPE_CHECKING, Any
from urllib.parse import parse_qs, urlparse

from provide.telemetry import get_logger
from provide.uterm.cloudflare._invitations import seal
from provide.uterm.cloudflare._session_ids import is_a_shell
from provide.uterm.cloudflare.api._ask_session import ask_the_session
from provide.uterm.cloudflare.api._body import NAMES_A_TENANT, read_json_or_default
from provide.uterm.cloudflare.auth import access

from provide.uterm.json_nesting import loads
from provide.uterm.tunnel.token_hash import hash_token, verify_token

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.cloudflare.cf_types import Response, json_response
    from provide.uterm.cloudflare.state.registry import entry_has_digest_of, kv_text

    from provide.uterm.server.bridge.identity import Principal
else:
    try:
        from provide.uterm.cloudflare.cf_types import Response, json_response
        from provide.uterm.cloudflare.state.registry import entry_has_digest_of, kv_text
    except ImportError:  # pragma: no cover
        from cf_types import Response, json_response  # type: ignore[import-not-found,no-redef]
        from state.registry import entry_has_digest_of, kv_text  # type: ignore[import-not-found,no-redef]

logger = get_logger(__name__)

_TUNNEL_INVITE_TTL_S = 300

_INVITE_DIGESTS = ("share_invite_hash", "control_invite_hash")


def _issue_tunnel_invites(
    entry: dict[str, Any],
    *,
    share_token: str,
    control_token: str,
    now: float,
) -> tuple[str, str]:
    share_invite = secrets.token_urlsafe(32)
    control_invite = secrets.token_urlsafe(32)
    expires_at = now + _TUNNEL_INVITE_TTL_S
    entry.update(
        {
            "share_invite_hash": hash_token(share_invite),
            "share_invite_token": seal(share_token, share_invite),
            "share_invite_expires_at": expires_at,
            "control_invite_hash": hash_token(control_invite),
            "control_invite_token": seal(control_token, control_invite),
            "control_invite_expires_at": expires_at,
        }
    )
    return share_invite, control_invite


def _clear_tunnel_invites(entry: dict[str, Any]) -> None:
    for key in (
        "share_invite_hash",
        "share_invite_token",
        "share_invite_expires_at",
        "control_invite_hash",
        "control_invite_token",
        "control_invite_expires_at",
    ):
        entry.pop(key, None)


def _lifetime(raw: Any, usual_ttl_s: int) -> int | None:
    """How long a tunnel lasts whose create body asks for *raw*, or ``None`` when that cannot be read.

    As on the hosted server a minute at least, and 24 times the usual at most.
    """
    if raw is None:
        return usual_ttl_s
    try:
        return None if isinstance(raw, bool) else max(60, min(int(raw), usual_ttl_s * 24))
    except (TypeError, ValueError, OverflowError):
        return None


async def handle_tunnels(
    request: object, env: object, principal: Principal | None = None, *, usual_ttl_s: int = 3600
) -> object:
    """Handle POST /api/tunnels — create a tunnel session with share tokens.

    When ``principal`` is provided (JWT mode with authenticated caller),
    the tunnel is created with ``owner=principal.subject_id`` and
    ``visibility="private"``.  Tunnels authenticate their guests via
    bearer-capability URLs (share/control tokens), so the session itself
    should NOT be publicly listable — otherwise any authenticated caller
    can discover it through the normal fleet-listing API.
    """
    method = str(getattr(request, "method", "GET")).upper()
    if method != "POST":
        return json_response({"error": "method not allowed"}, status=405)
    if principal is not None and not access.may_make_sessions(principal):
        return json_response({"error": "forbidden"}, status=403)
    body = await read_json_or_default(request)
    if not isinstance(body, dict):
        return json_response({"error": "request body must be a JSON object"}, status=422)
    if "tenant_id" in body:
        return json_response({"error": NAMES_A_TENANT}, status=422)
    tags = body.get("tags", [])
    if not isinstance(tags, list) or not all(isinstance(tag, str) for tag in tags):
        return json_response({"error": "tags must be a list of strings"}, status=422)
    ttl_s = _lifetime(body.get("ttl_s"), usual_ttl_s)
    if ttl_s is None:
        return json_response({"error": "ttl_s must be a whole number"}, status=422)
    tunnel_type = str(body.get("tunnel_type", "terminal"))
    display_name = str(body.get("display_name") or "")
    tunnel_id = f"tunnel-{uuid.uuid4().hex[:12]}"
    if not display_name:
        display_name = tunnel_id

    worker_token = secrets.token_urlsafe(32)
    share_token = secrets.token_urlsafe(32)
    control_token = secrets.token_urlsafe(32)

    now = time.time()
    expires_at = now + ttl_s

    owner = getattr(principal, "subject_id", None) if principal is not None else None
    visibility = "private" if owner is not None else "public"

    # Tokens are stored as BLAKE2b digests; the plain values leave this
    # function only in the response below. KV storage is at-rest-encrypted
    # but disclosure of a KV dump (debugging, leaked credentials, mis-issued
    # access) would otherwise expose every active bearer in plaintext.
    entry = {
        "session_id": tunnel_id,
        "display_name": display_name,
        "created_at": now,
        "expires_at": expires_at,
        "connector_type": f"tunnel:{tunnel_type}",
        "lifecycle_state": "waiting",
        "input_mode": "open",
        "connected": False,
        "auto_start": False,
        "tags": tags,
        "recording_enabled": True,
        "recording_available": False,
        "owner": owner,
        "tenant_id": getattr(principal, "tenant_id", None),
        "visibility": visibility,
        "last_error": None,
        "hijacked": False,
        "tunnel_type": tunnel_type,
        "worker_token_hash": hash_token(worker_token),
        "share_token_hash": hash_token(share_token),
        "control_token_hash": hash_token(control_token),
        "issued_ip": _address_of(request),
        "share_page": "inspect" if tunnel_type == "http" else "session",
    }
    share_invite, control_invite = _issue_tunnel_invites(
        entry,
        share_token=share_token,
        control_token=control_token,
        now=now,
    )
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is not None:
        await kv.put(f"session:{tunnel_id}", json.dumps(entry))

    base_url = str(getattr(request, "url", "")).split("/api/")[0]
    return json_response(
        {
            "tunnel_id": tunnel_id,
            "display_name": display_name,
            "tunnel_type": tunnel_type,
            "ws_endpoint": f"/tunnel/{tunnel_id}",
            "worker_token": worker_token,
            "share_url": f"{base_url}/s/{tunnel_id}?invite={share_invite}",
            "control_url": f"{base_url}/s/{tunnel_id}?invite={control_invite}",
            "expires_at": expires_at,
        }
    )


def _refusal_to_manage(principal: Any, tunnel_id: str, entry: dict[str, Any]) -> object | None:
    """The answer to whoever may not change the tokens of a tunnel, or ``None`` for its owner and its admins.

    ``principal=None`` is a deployment where nobody signs in.
    """
    if principal is None or access.may_manage(principal, entry, tunnel_id):
        return None
    if not access.is_there_for(principal, entry, tunnel_id):
        return json_response({"error": "not found"}, status=404)
    return json_response({"error": "forbidden"}, status=403)


def _address_of(request: object) -> str:
    """Whom new tokens are for, where ``TUNNEL_IP_BINDING`` is on."""
    return str(getattr(request, "headers", {}).get("CF-Connecting-IP") or "")


async def _change_credentials(request: object, env: object, kv: Any, tunnel_id: str, entry: dict[str, Any]) -> None:
    """Write an entry with other tokens, and see that it stays.

    The session's object writes its status into the same entry, and the registry
    may show it for another minute what was there before. It is told first, so
    that it neither lets the old tokens in nor writes them back.
    """
    entry["credentials_at"] = time.time()
    try:
        response = await ask_the_session(
            request, env, tunnel_id, "credentials", {"credentials_at": entry["credentials_at"]}
        )
        told = int(response.status) == 200
    except Exception as exc:
        told = False
        logger.debug("session unreachable tunnel_id=%s: %s", tunnel_id, type(exc).__name__)
    if not told:
        logger.warning("session not told of its other tokens, old ones may work for a minute tunnel_id=%s", tunnel_id)
    await kv.put(f"session:{tunnel_id}", json.dumps(entry))


async def handle_tunnel_revoke_tokens(
    request: object, env: object, tunnel_id: str, principal: object | None = None
) -> object:
    """Handle DELETE /api/tunnels/{id}/tokens — revoke all tokens.

    Owner or admin only.  Without this check any authenticated caller
    could revoke someone else's tunnel (the reviewer reproduced this
    with a CF Access service token against an owned tunnel).
    """
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return json_response({"error": "SESSION_REGISTRY not configured"}, status=500)
    try:
        raw = await kv_text(kv, f"session:{tunnel_id}")
    except Exception:
        return None
    if raw is None or is_a_shell(tunnel_id):
        return json_response({"error": "not found"}, status=404)
    try:
        entry = loads(raw)
    except (json.JSONDecodeError, TypeError):
        return json_response({"error": "corrupt entry"}, status=500)
    refusal = _refusal_to_manage(principal, tunnel_id, entry)
    if refusal is not None:
        return refusal
    entry["worker_token_hash"] = None
    entry["share_token_hash"] = None
    entry["control_token_hash"] = None
    entry["revoked"] = True
    _clear_tunnel_invites(entry)
    await _change_credentials(request, env, kv, tunnel_id, entry)
    return json_response({"ok": True, "session_id": tunnel_id})


async def handle_tunnel_rotate_tokens(
    request: object,
    env: object,
    tunnel_id: str,
    principal: object | None = None,
    *,
    ttl_s: int = 3600,
) -> object:
    """Handle POST /api/tunnels/{id}/tokens/rotate — generate new tokens.

    Owner or admin only (same justification as revoke above).
    """
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return json_response({"error": "SESSION_REGISTRY not configured"}, status=500)
    try:
        raw = await kv_text(kv, f"session:{tunnel_id}")
    except Exception:
        return None
    if raw is None or is_a_shell(tunnel_id):
        return json_response({"error": "not found"}, status=404)
    try:
        entry = loads(raw)
    except (json.JSONDecodeError, TypeError):
        return json_response({"error": "corrupt entry"}, status=500)
    refusal = _refusal_to_manage(principal, tunnel_id, entry)
    if refusal is not None:
        return refusal

    new_worker = secrets.token_urlsafe(32)
    new_share = secrets.token_urlsafe(32)
    new_control = secrets.token_urlsafe(32)
    expires_at = time.time() + ttl_s

    entry["worker_token_hash"] = hash_token(new_worker)
    entry["share_token_hash"] = hash_token(new_share)
    entry["control_token_hash"] = hash_token(new_control)
    entry["expires_at"] = expires_at
    entry["issued_ip"] = _address_of(request)
    entry.pop("revoked", None)  # rotation re-enables a revoked tunnel
    tunnel_type = str(entry.get("tunnel_type") or "terminal")
    # Mirrored in server/routes/api.py — keep both in sync.
    share_page = "inspect" if tunnel_type == "http" else "session"
    entry["share_page"] = share_page
    share_invite, control_invite = _issue_tunnel_invites(
        entry,
        share_token=new_share,
        control_token=new_control,
        now=time.time(),
    )
    await _change_credentials(request, env, kv, tunnel_id, entry)

    base_url = str(getattr(request, "url", "")).split("/api/")[0]
    return json_response(
        {
            "tunnel_id": tunnel_id,
            "ws_endpoint": f"/tunnel/{tunnel_id}",
            "worker_token": new_worker,
            "share_url": f"{base_url}/s/{tunnel_id}?invite={share_invite}",
            "control_url": f"{base_url}/s/{tunnel_id}?invite={control_invite}",
            "expires_at": expires_at,
        }
    )


async def resolve_share_context(
    request: object, env: object, tunnel_id: str, config: object = None
) -> tuple[str, str] | None:
    """Return ``(page_kind, share_role)`` for a valid share-token cookie."""
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return None
    try:
        raw = await kv_text(kv, f"session:{tunnel_id}")
    except Exception:
        return None
    if raw is None or is_a_shell(tunnel_id):
        return None
    try:
        session = loads(raw)
    except (json.JSONDecodeError, TypeError):
        return None

    if not isinstance(session, dict):
        return None

    # Explicit revocation: handle_tunnel_revoke_tokens sets this flag.  Without
    # the check the implicit-viewer branch below would grant access when both
    # tokens are None (the post-revocation state).
    if session.get("revoked"):
        return None

    share_tok_hash = session.get("share_token_hash") or ""
    control_tok_hash = session.get("control_token_hash") or ""

    ip_binding = False
    if config is not None:
        ip_binding = bool(getattr(config, "tunnel_ip_binding", False))

    provided = None
    try:
        from http.cookies import SimpleCookie

        cookie_header = str(
            getattr(request, "headers", {}).get("cookie") or getattr(request, "headers", {}).get("Cookie") or ""
        )
        cookies = SimpleCookie(cookie_header)
        cookie_key = f"uterm_tunnel_{tunnel_id}"
        if cookie_key in cookies:
            provided = cookies[cookie_key].value
    except Exception:
        # Cookie header missing or malformed: no token provided, rejected by the check below.
        pass

    # Check expiry.
    expires_at = session.get("expires_at")
    if isinstance(expires_at, (int, float)) and time.time() > float(expires_at):
        return None

    # Constant-time hash compare; tokens are stored as BLAKE2b digests.
    role: str | None = None
    if provided and verify_token(str(provided), str(control_tok_hash)):
        role = "operator"
    elif provided and verify_token(str(provided), str(share_tok_hash)):
        role = "viewer"

    if role is None:
        return None

    # IP binding: a valid token from the wrong origin IP is rejected.
    if ip_binding:
        issued_ip = session.get("issued_ip") or ""
        client_ip = ""
        try:
            headers = getattr(request, "headers", {})
            client_ip = str(headers.get("CF-Connecting-IP") or headers.get("cf-connecting-ip") or "")
        except Exception:
            # Headers unreadable: client_ip stays empty, so an IP-bound token is rejected below.
            pass
        if issued_ip and client_ip != issued_ip:
            return None

    if role == "operator":
        return ("operator", role)
    return (str(session.get("share_page") or "session"), role)


async def consume_tunnel_invite(request: object, env: object, tunnel_id: str) -> tuple[str, str, str] | None:
    """Ask the session DO to consume a one-time invite atomically."""
    try:
        query = parse_qs(urlparse(str(request.url)).query)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
        invite = (query.get("invite", [None]) or [None])[0]
    except Exception:
        invite = None
    # A made-up invitation wakes no object, let alone one that nobody created.
    if not invite or is_a_shell(tunnel_id) or not await entry_has_digest_of(env, tunnel_id, invite, _INVITE_DIGESTS):
        return None

    try:
        response = await ask_the_session(request, env, tunnel_id, "redeem", {"invite": str(invite)})
        if int(getattr(response, "status", 500)) != 200:
            return None
        raw = await response.text() if hasattr(response, "text") else getattr(response, "body", "")
        data = loads(str(raw))
        page, role, token = data.get("page"), data.get("role"), data.get("token")
        if isinstance(page, str) and isinstance(role, str) and isinstance(token, str):
            return page, role, token
    except Exception as exc:
        logger.warning("tunnel invite not redeemed tunnel_id=%s: %s", tunnel_id, type(exc).__name__)
    return None


async def handle_share_route(
    request: object,
    env: object,
    tunnel_id: str,
    spa_response: Callable[..., Response],
) -> Response:
    """Serve a shared tunnel page when the presented token is valid."""
    share_context = await resolve_share_context(request, env, tunnel_id)
    if share_context is None:
        # Return 404 for both "not found" and "invalid token" to prevent enumeration.
        return json_response({"error": "not_found", "session_id": tunnel_id}, status=404)

    page_kind, share_role = share_context
    return spa_response(
        page_kind,
        session_id=tunnel_id,
        surface="operator" if share_role == "operator" else "user",
        share_role=share_role,
    )
