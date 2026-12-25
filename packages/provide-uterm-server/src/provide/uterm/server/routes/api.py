#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation-enforced at killed==100 ([tool.mutmut]); bound suite: tests/server/test_routes_mutation_killing.py (router-endpoint extraction, mocked Request).
"""HTTP API routes for the hosted server app.

This module aggregates sub-routers (sessions, tunnels, webhooks, SSE, API keys)
under the ``/api`` prefix and adds metrics endpoints.
"""

from __future__ import annotations

import asyncio

from fastapi import APIRouter, HTTPException, Request
from fastapi.responses import PlainTextResponse

from provide.uterm.server.routes.api_keys import create_api_keys_router
from provide.uterm.server.routes.pam_events import register_pam_event_routes
from provide.uterm.server.routes.previous_sessions import register_previous_session_routes
from provide.uterm.server.routes.profiles import register_profile_routes
from provide.uterm.server.routes.sessions import register_session_routes
from provide.uterm.server.routes.sse import register_sse_routes
from provide.uterm.server.routes.tunnels import register_tunnel_routes
from provide.uterm.server.routes.viewers import register_viewer_routes
from provide.uterm.server.routes.webhooks import register_webhook_routes


async def _require_metrics_auth(request: Request) -> None:
    """Reject the request with 401 when metrics auth is enabled and the caller
    is anonymous. No-op when ``security.metrics_require_auth`` is False (the
    default) or no config is present (unit-test request mocks)."""
    cfg = getattr(request.app.state, "uterm_config", None)
    if cfg is None or not cfg.security.metrics_require_auth:
        return
    from provide.uterm.server.auth import resolve_http_principal

    # Reading it verifies the token, which may have to fetch the issuer's keys.
    principal = resolve_http_principal(request, cfg.auth)
    if await asyncio.to_thread(lambda: principal.subject_id) == "anonymous":
        raise HTTPException(status_code=401, detail="authentication required for /metrics")


def create_api_router() -> APIRouter:
    router = APIRouter(prefix="/api")
    router.include_router(create_api_keys_router())
    register_session_routes(router)
    register_viewer_routes(router)
    register_previous_session_routes(router)
    register_profile_routes(router)
    register_tunnel_routes(router)
    register_sse_routes(router)
    register_webhook_routes(router)
    register_pam_event_routes(router)

    @router.get("/metrics")
    async def metrics(request: Request) -> dict[str, object]:
        await _require_metrics_auth(request)
        payload = getattr(request.app.state, "uterm_metrics", {})
        if not isinstance(payload, dict):
            payload = {}
        return {"metrics": payload}

    @router.get("/metrics/prometheus")
    async def metrics_prometheus(request: Request) -> PlainTextResponse:
        await _require_metrics_auth(request)
        payload = getattr(request.app.state, "uterm_metrics", {})
        if not isinstance(payload, dict):
            payload = {}
        lines: list[str] = []
        for name in sorted(payload):
            lines.append(f"# TYPE {name} counter")
            lines.append(f"{name} {payload[name]}")
        body = "\n".join(lines) + ("\n" if lines else "")
        return PlainTextResponse(body, media_type="text/plain; version=0.0.4; charset=utf-8")

    return router
