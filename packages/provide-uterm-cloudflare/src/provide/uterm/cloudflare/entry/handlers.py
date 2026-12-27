#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""HTTP API request handlers and the route dispatcher.

Exposes the per-route async handlers (``_handle_sessions``,
``_handle_connect``), the lightweight ``_api_*``
indirection used by the RouteDef capability map, and the top-level
``_route_request`` entry point used by ``Default.fetch``.
"""

from __future__ import annotations

import json as _json
import re
import time
import uuid
from typing import TYPE_CHECKING, Any
from urllib.parse import quote

from provide.telemetry import get_logger
from provide.uterm.cloudflare._session_ids import is_a_shell, path_of
from provide.uterm.cloudflare.api._body import TOO_LONG, BodyTooLongError, body_problem, read_json_or_default
from provide.uterm.cloudflare.api._cross_site import changes_state, is_cross_site
from provide.uterm.cloudflare.api._delete_sessions import delete_sessions
from provide.uterm.cloudflare.auth.access import belongs, may_make_sessions, may_read, session_record
from provide.uterm.cloudflare.entry import auth as _auth_mod
from provide.uterm.cloudflare.entry.admission import turn_away
from provide.uterm.cloudflare.entry.auth import _require_jwt, _runs_the_deployment
from provide.uterm.cloudflare.entry.fallback_stubs import CloudflareConfig, Response, json_response
from provide.uterm.cloudflare.entry.share_tokens import _attach_share_token_cookie, _share_token_cookie_header
from provide.uterm.cloudflare.entry.spa import _resolve_spa_route, _spa_response

from provide.uterm.server.bridge.identity import Principal

logger = get_logger(__name__)

_NOBODY = Principal(subject_id="anonymous")
_WHERE_NOBODY_SIGNS_IN = Principal(subject_id="dev-user", roles=frozenset({"admin"}))


def _entry_attr(name: str) -> Any:
    """Resolve ``provide.uterm.cloudflare.entry.<name>`` lazily.

    Tests patch ``provide.uterm.cloudflare.entry.<name>`` (the package
    namespace) for the public re-exports ``get_kv_session``,
    ``list_kv_sessions``, ``delete_kv_session``, and ``serve_asset``.  Direct
    submodule imports here would capture the original references and bypass
    those patches; resolving through the package namespace at call time keeps
    the mocking surface intact for those public symbols.
    """
    from provide.uterm.cloudflare import entry as _entry_pkg

    return getattr(_entry_pkg, name)


async def _decode_jwt_principal(request: object, config: CloudflareConfig) -> Any:
    """Resolve the JWT principal via the ``auth`` submodule.

    Indirection via :mod:`provide.uterm.cloudflare.entry.auth` keeps tests
    able to patch ``entry.auth._decode_jwt_principal`` to inject fake
    principals.

    ``None`` is for a deployment where nobody signs in. Whoever had to and whose
    token has run out since it was looked at is somebody without a role.
    """
    principal = await _auth_mod._decode_jwt_principal(request, config)
    if principal is None and config.jwt.mode == "jwt":  # ty:ignore[unresolved-attribute]
        return _NOBODY
    return principal


_STATIC_ASSET_PATH = re.compile(r"^/[a-zA-Z0-9._/-]+\.(?:html|css|js)$")


async def _handle_sessions(request: object, env: object, config: CloudflareConfig) -> Response:
    """Handle GET/DELETE /api/sessions."""
    method = str(getattr(request, "method", "GET")).upper()
    if method == "DELETE":
        return await delete_sessions(request, env, await _decode_jwt_principal(request, config))
    # GET: what the listing has is what the caller may read one by one.
    principal = await _decode_jwt_principal(request, config)
    kv_configured = getattr(env, "SESSION_REGISTRY", None) is not None
    sessions = await _entry_attr("list_kv_sessions")(env)
    if not _runs_the_deployment(principal, config):
        sessions = [s for s in sessions if not is_a_shell(str(s.get("session_id") or ""))]
    if principal is not None:
        named = [(str(s.get("session_id") or ""), s) for s in sessions]
        sessions = [
            session_record(s, within=belongs(principal, s, name)) for name, s in named if may_read(principal, s, name)
        ]
    scope = "fleet" if kv_configured else "local"
    return json_response(sessions, headers={"X-Sessions-Scope": scope})


async def _handle_connect(request: object, env: object, config: CloudflareConfig) -> Response:
    """Handle POST /api/connect — create a session in KV."""
    method = str(getattr(request, "method", "GET")).upper()
    if method != "POST":
        return json_response({"error": "method not allowed"}, status=405)
    body = await read_json_or_default(request)
    problem = body_problem(
        body, {"connector_type": "string", "display_name": "string", "input_mode": "string", "tags": "strings"}
    )
    if problem is not None:
        return json_response({"error": problem}, status=422)
    from provide.uterm.cloudflare.turns import FIELDS
    from provide.uterm.cloudflare.turns import problem as turn_problem

    if issue := turn_problem(body):
        return json_response({"error": issue}, status=422)
    connector_type = body.get("connector_type") or "shell"
    principal = await _decode_jwt_principal(request, config)
    if principal is not None and not may_make_sessions(principal):
        return json_response({"error": "forbidden"}, status=403)
    if connector_type == "ushell" and not _runs_the_deployment(principal, config):
        return json_response({"error": "forbidden"}, status=403)
    prefix = "ushell" if connector_type == "ushell" else "connect"
    session_id = f"{prefix}-{uuid.uuid4().hex[:12]}"
    display_name = body.get("display_name") or session_id
    input_mode = body.get("input_mode")
    if input_mode is None:
        input_mode = "open"
    if input_mode not in ("hijack", "open"):
        return json_response({"error": "input_mode must be 'hijack' or 'open'"}, status=422)
    tags = body.get("tags") or []
    created_at = time.time()
    owner = principal.subject_id if principal is not None else None
    visibility = "private" if principal is not None else "public"
    entry = {
        **{key: body[key] for key in FIELDS if key in body},
        "session_id": session_id,
        "display_name": display_name,
        "created_at": created_at,
        "connector_type": connector_type,
        "lifecycle_state": "waiting",
        "input_mode": input_mode,
        "connected": False,
        "auto_start": False,
        "tags": tags,
        "recording_enabled": True,
        "recording_available": False,
        "owner": owner,
        "tenant_id": principal.tenant_id if principal is not None else None,
        "visibility": visibility,
        "last_error": None,
    }
    kv = getattr(env, "SESSION_REGISTRY", None)
    if kv is None:
        return json_response({"error": "SESSION_REGISTRY not configured"}, status=500)
    await kv.put(f"session:{session_id}", _json.dumps({**entry, "hijacked": False}))
    return json_response({**entry, "url": f"/app/session/{session_id}"})


async def _route_request(request: object, env: object, config: CloudflareConfig) -> Response:
    """Route an incoming request to the appropriate handler."""
    from provide.uterm.cloudflare.entry.registry import _extract_worker_id

    path = path_of(request)

    # Every route that changes something takes the cookie somebody signed in with.
    url = str(request.url)  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
    if changes_state(str(getattr(request, "method", "GET"))) and is_cross_site(request, url):
        return json_response({"error": "cross_site_blocked"}, status=403)

    # Public routes (no auth).
    if path == "/api/health":
        return json_response({"ok": True, "service": "provide-uterm-cloudflare", "environment": config.environment})  # ty:ignore[unresolved-attribute]
    if path.startswith("/api/lifecycle/"):
        auth_error = await _require_jwt(request, config)
        if auth_error is not None:
            return auth_error
        if path == "/api/lifecycle/capabilities":
            return json_response(
                {
                    "browser_quota": {
                        "supported": False,
                        "error": "per_principal_browser_quota_unsupported",
                        "refusal_route": "/api/lifecycle/browser-quota",
                    },
                    "governance": {
                        "supported": False,
                        "error": "unsupported_governance",
                        "refusal_route": "/api/lifecycle/governance",
                    },
                }
            )
        lifecycle_errors = {
            "/api/lifecycle/browser-quota": "per_principal_browser_quota_unsupported",
            "/api/lifecycle/governance": "unsupported_governance",
        }
        if path in lifecycle_errors:
            return json_response({"error": lifecycle_errors[path], "supported": False}, status=501)
    if path.startswith("/assets/"):
        return _entry_attr("serve_asset")(path.removeprefix("/assets/"))
    if _STATIC_ASSET_PATH.match(path):
        return _entry_attr("serve_asset")(path.removeprefix("/"))

    spa = _resolve_spa_route(path)
    # Share/SPA invite paths need tunnel helpers; load them only here so a
    # missing vendored ``provide.uterm.tunnel`` cannot 500 browser/worker WS
    # upgrades (those proxy to the DO without share resolution).
    if spa is not None and "session_id" in spa[1]:
        try:
            from provide.uterm.cloudflare.api._tunnel_api import (
                consume_tunnel_invite as _consume_tunnel_invite,
            )
            from provide.uterm.cloudflare.api._tunnel_api import (
                resolve_share_context as _resolve_share_context,
            )
        except ImportError:  # pragma: no cover
            import importlib

            _tunnel_api = importlib.import_module("api._tunnel_api")
            _consume_tunnel_invite = _tunnel_api.consume_tunnel_invite
            _resolve_share_context = _tunnel_api.resolve_share_context

        if spa[0] == "share":
            # /s/{id}?invite=... consumes a one-time invite, stamps an HttpOnly
            # cookie, then redirects to a clean /app URL.
            sid = str(spa[1]["session_id"])
            # Not for HEAD: who only looks whether a link is there does not take it from the guest.
            follows = str(getattr(request, "method", "GET")).upper() == "GET"
            invite_context = await _consume_tunnel_invite(request, env, sid) if follows else None
            if invite_context is not None:
                page, _share_role, token = invite_context
                target = f"/app/{page}/{quote(sid)}"
                headers = {"location": target}
                cookie = _share_token_cookie_header(request, sid, token)
                if cookie is not None:
                    headers["Set-Cookie"] = cookie
                return Response(None, status=302, headers=headers)  # ty:ignore[call-non-callable]
            share_context = await _resolve_share_context(request, env, sid, config)
            if share_context is None:
                return json_response({"error": "not_found", "session_id": sid}, status=404)
            page, _share_role = share_context
            target = f"/app/{page}/{quote(sid)}"
            return Response(None, status=302, headers={"location": target})  # ty:ignore[call-non-callable]

        share_context = await _resolve_share_context(request, env, str(spa[1]["session_id"]), config)
        if share_context is not None:
            _, share_role = share_context
            # Use the URL-requested page kind (inspect, replay, session, operator)
            # rather than the token-derived kind from resolve_share_context.
            page_kind = spa[0]
            response = _spa_response(
                page_kind,
                session_id=str(spa[1]["session_id"]),
                surface="operator" if share_role == "operator" else "user",
                share_role=share_role,
            )
            return _attach_share_token_cookie(response, request, str(spa[1]["session_id"]))

    if spa is not None:
        auth_error = await _require_jwt(request, config)
        if auth_error is not None:
            return auth_error
        return _spa_response(spa[0], **spa[1])

    from provide.uterm.cloudflare.entry.route_defs import dispatch_api_route

    api_response = await dispatch_api_route(request, env, config, path)
    if api_response is not None:
        return api_response

    # DO-proxied routes (includes /tunnel/{id} for WSS upgrade).
    worker_id = _extract_worker_id(path)
    if worker_id is not None:
        namespace = getattr(env, "SESSION_RUNTIME", None)
        if namespace is None:
            return json_response({"error": "SESSION_RUNTIME binding missing"}, status=500)
        refusal = await turn_away(request, env, config, path, worker_id)
        if refusal is not None:
            return refusal
        return await namespace.get(namespace.idFromName(worker_id)).fetch(request)  # pragma: no cover

    return json_response({"error": "not_found", "path": path}, status=404)


async def _api_sessions(request: object, env: object, config: CloudflareConfig) -> Response:
    return await _handle_sessions(request, env, config)


async def _api_connect(request: object, env: object, config: CloudflareConfig) -> Response:
    return await _handle_connect(request, env, config)


async def _api_tunnels(request: object, env: object, config: CloudflareConfig) -> Response:
    try:
        from provide.uterm.cloudflare.api._tunnel_api import handle_tunnels
    except ImportError:  # pragma: no cover
        if TYPE_CHECKING:
            from provide.uterm.cloudflare.api._tunnel_api import handle_tunnels
        else:
            from api._tunnel_api import handle_tunnels

    principal = await _decode_jwt_principal(request, config)
    return await handle_tunnels(request, env, principal, usual_ttl_s=config.tunnel_token_ttl_s)  # ty:ignore[unresolved-attribute]


async def _api_tunnel_revoke(request: object, env: object, config: CloudflareConfig, tunnel_id: str) -> Response:
    try:
        from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_revoke_tokens
    except ImportError:  # pragma: no cover
        if TYPE_CHECKING:
            from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_revoke_tokens
        else:
            from api._tunnel_api import handle_tunnel_revoke_tokens

    principal = await _decode_jwt_principal(request, config)
    return await handle_tunnel_revoke_tokens(request, env, tunnel_id, principal)


async def _api_tunnel_rotate(request: object, env: object, config: CloudflareConfig, tunnel_id: str) -> Response:
    try:
        from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_rotate_tokens
    except ImportError:  # pragma: no cover
        if TYPE_CHECKING:
            from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_rotate_tokens
        else:
            from api._tunnel_api import handle_tunnel_rotate_tokens

    principal = await _decode_jwt_principal(request, config)
    return await handle_tunnel_rotate_tokens(request, env, tunnel_id, principal, ttl_s=config.tunnel_token_ttl_s)  # ty:ignore[unresolved-attribute]


async def _api_pam_events(request: object, env: object, config: CloudflareConfig) -> Response:
    try:
        from provide.uterm.cloudflare.api._pam import handle_pam_event
    except ImportError:  # pragma: no cover
        from api._pam import handle_pam_event  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]

    return await handle_pam_event(request, env, await _decode_jwt_principal(request, config))


async def _api_profiles(request: object, env: object, config: CloudflareConfig) -> Response:
    from provide.uterm.cloudflare.api._profiles import route_profiles

    path = path_of(request)
    method = str(getattr(request, "method", "GET")).upper()
    principal = await _decode_jwt_principal(request, config) or _WHERE_NOBODY_SIGNS_IN
    try:
        return await route_profiles(request, env, path, method, principal)
    except BodyTooLongError:
        return json_response({"detail": TOO_LONG}, status=413)


__all__ = [
    "_STATIC_ASSET_PATH",
    "_api_connect",
    "_api_pam_events",
    "_api_profiles",
    "_api_sessions",
    "_api_tunnel_revoke",
    "_api_tunnel_rotate",
    "_api_tunnels",
    "_handle_connect",
    "_handle_sessions",
    "_route_request",
]
