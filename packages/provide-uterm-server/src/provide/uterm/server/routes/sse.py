#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation-enforced at killed==100 ([tool.mutmut]); bound suite: tests/server/test_routes_mutation_killing.py (router-endpoint extraction, mocked Request).
"""SSE streaming route for the hosted server app.

Exposes ``GET /api/sessions/{session_id}/events/stream`` which delivers events
from the EventBus as a persistent ``text/event-stream`` response.  Each event
is formatted as ``data: {json}\\n\\n``.  A heartbeat line is emitted every
``_HEARTBEAT_S`` seconds of idle time so proxies don't close the connection.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Annotated, cast

from fastapi import APIRouter, HTTPException, Path, Query, Request
from fastapi.responses import StreamingResponse

from provide.uterm.api_routes import API_ROUTES, RouteDef
from provide.uterm.server.bridge.hub.refusals import refusals_answered
from provide.uterm.server.routes._helpers import watch_pattern
from provide.uterm.server.routes.route_defs import bind_api_routes
from provide.uterm.server.viewer_revocation import share_viewer_streams, stream_until_revoked

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.server.auth import Principal
    from provide.uterm.server.authorization import AuthorizationService
    from provide.uterm.server.registry import SessionRegistry

_HEARTBEAT_S = 15.0

# Validated session_id path parameter — rejects path-unsafe characters.
_SessionId = Annotated[str, Path(pattern=r"^[\w\-]+$")]


def _registry(request: Request) -> SessionRegistry:
    return cast("SessionRegistry", request.app.state.uterm_registry)


def _authz(request: Request) -> AuthorizationService:
    return cast("AuthorizationService", request.app.state.uterm_authz)


def sse_capability_handlers() -> dict[str, Callable[..., object]]:
    """Return the FastAPI handlers for shared SSE RouteDefs."""

    async def stream_events(
        request: Request,
        session_id: _SessionId,
        event_types: Annotated[str | None, Query(max_length=500)] = None,
        pattern: Annotated[str | None, Query(max_length=200)] = None,
    ) -> StreamingResponse:
        """Stream session events as Server-Sent Events.

        Keeps the connection open and pushes ``data: {json}\\n\\n`` for each
        event.  A heartbeat is sent every 15 s of idle time.  The stream ends
        when the worker disconnects (a final ``worker_disconnected`` event is
        sent) or the client closes the connection.

        When the server has no EventBus configured, the stream closes
        immediately after sending any buffered events.
        """
        principal = getattr(request.state, "uterm_principal", None)
        if principal is None:  # pragma: no cover — middleware always sets this
            raise HTTPException(status_code=500, detail="principal was not resolved")
        principal = cast("Principal", principal)

        authz = _authz(request)
        registry = _registry(request)

        definition = await registry.get_definition(session_id)
        if definition is None:
            raise HTTPException(status_code=404, detail=f"unknown session: {session_id}")
        if not await authz.can_read_session(principal, definition):
            raise HTTPException(status_code=403, detail="insufficient privileges")

        event_bus = getattr(request.app.state.uterm_hub, "event_bus", None)
        if event_bus is not None:
            # Now: the stream subscribes once its answer has begun.
            with refusals_answered():
                event_bus.require_room(session_id)

        event_types_list = [e.strip() for e in event_types.split(",") if e.strip()] if event_types else None
        generator = registry.stream_session_events(
            session_id,
            event_types=event_types_list,
            pattern=watch_pattern(pattern),
            heartbeat_s=_HEARTBEAT_S,
            recipient=request,
        )
        # A share viewer's stream is ended if the session's viewers are revoked.
        streams = share_viewer_streams(request.app)
        return StreamingResponse(
            stream_until_revoked(generator, streams, authz, principal, session_id),
            media_type="text/event-stream",
            headers={
                "Cache-Control": "no-cache",
                "X-Accel-Buffering": "no",
            },
        )

    return {"sessions.events_stream": stream_events}


async def _unregistered_capability_handler() -> None:
    """Satisfy the adapter's complete-inventory validation for unbound routes."""
    raise RuntimeError("unregistered shared API capability invoked")


def register_sse_routes(router: APIRouter) -> None:
    """Bind the shared SSE HTTP family exactly once through RouteDefs."""
    sse_handlers = sse_capability_handlers()
    handlers: dict[str, Callable[..., object]] = {
        route.capability: _unregistered_capability_handler for route in API_ROUTES
    }
    handlers.update(sse_handlers)
    selected: tuple[RouteDef, ...] = tuple(route for route in API_ROUTES if route.capability in sse_handlers)
    sse_router = APIRouter()
    bind_api_routes(sse_router, handlers, selected)
    router.routes.extend(sse_router.routes)
