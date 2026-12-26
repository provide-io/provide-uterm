#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

from typing import TYPE_CHECKING

from provide.uterm.cloudflare._session_ids import path_of
from provide.uterm.cloudflare.api._body import TOO_LONG, BodyTooLongError
from provide.uterm.cloudflare.api._cross_site import changes_state, is_cross_site

from ._hijack import route_hijack
from ._session import SESSION_CAPABILITIES, SESSION_ROUTE_REGISTRY
from ._shared import _session_status_item

try:
    from provide.uterm.cloudflare.cf_types import json_response
except ImportError:  # pragma: no cover — CF flat-path fallback
    from cf_types import json_response  # type: ignore[import-not-found,no-redef]  # ty:ignore[unresolved-import]

if TYPE_CHECKING:
    from provide.uterm.cloudflare.contracts import RuntimeProtocol


async def _check_session_visibility(runtime: RuntimeProtocol, request: object) -> object | None:
    """Return a 403 Response if the caller cannot access the session, or None.

    Who can is what the hosted server's ``can_read_session`` says; see
    ``SessionRuntime.may_read_session``.
    """
    if await runtime.may_read_session(request, await runtime.browser_role_for_request(request)):
        return None
    return json_response({"error": "forbidden"}, status=403)


async def route_http(runtime: RuntimeProtocol, request: object) -> object:
    try:
        return await _route(runtime, request)
    except BodyTooLongError:
        return json_response({"error": TOO_LONG}, status=413)


async def _route(runtime: RuntimeProtocol, request: object) -> object:
    url = str(getattr(request, "url", ""))
    path = path_of(request)
    method = str(getattr(request, "method", "GET")).upper()

    # CSRF guard: reject cross-site browser requests to state-changing routes.
    # Defends the cookie-authenticated POSTs (hijack acquire/send, input_mode,
    # disconnect_worker, …) regardless of the Cloudflare-managed CF_Authorization
    # SameSite attribute. Read-only GETs are unaffected.
    if changes_state(method) and is_cross_site(request, url):
        return json_response({"error": "cross_site_blocked"}, status=403)

    if path == "/api/health":
        return json_response({"ok": True, "service": "provide-uterm-cloudflare"})

    if path == "/api/sessions":
        return json_response([_session_status_item(runtime)], headers={"X-Sessions-Scope": "local"})

    hijack_result = await route_hijack(runtime, request, path, url, method)
    if hijack_result is not None:
        return hijack_result

    match = SESSION_ROUTE_REGISTRY.match(method, path)
    if match is not None:
        if match.params["session_id"] != runtime.worker_id or getattr(runtime, "_deleted_at", None) is not None:
            return json_response({"error": "not_found", "path": path}, status=404)
        guard = await _check_session_visibility(runtime, request)
        if guard is not None:
            return guard
        # Whoever only watches a public session has no part in its past.
        if match.route.capability.startswith("sessions.recording") and not await runtime.is_of_the_tenant(request):
            return json_response({"error": "forbidden"}, status=403)
        # A webhook sends what the terminal shows elsewhere, and where to is
        # nobody's business who only watches it.
        if match.route.capability.startswith("sessions.webhooks.") and not await runtime.may_manage_session(request):
            return json_response({"error": "forbidden"}, status=403)
        return await SESSION_CAPABILITIES[match.route.capability](
            runtime, request, path, url, match.route, match.params
        )

    allowed = SESSION_ROUTE_REGISTRY.allowed_methods(path)
    if allowed:
        return json_response(
            {"error": "method not allowed"},
            status=405,
            headers={"Allow": ", ".join(allowed_method.value for allowed_method in allowed)},
        )
    if any(_matches_route_shape(path, route.template) for route in SESSION_ROUTE_REGISTRY.routes):
        return json_response({"error": "invalid route parameter"}, status=422)

    return json_response({"error": "not_found", "path": path}, status=404)


def _matches_route_shape(path: str, template: str) -> bool:
    """Return whether a malformed path has the shape of a session RouteDef."""
    path_segments = path.split("/")[1:]
    template_segments = template.split("/")[1:]
    return len(path_segments) == len(template_segments) and all(
        bool(actual) if expected.startswith("{") else actual == expected
        for actual, expected in zip(path_segments, template_segments, strict=True)
    )
