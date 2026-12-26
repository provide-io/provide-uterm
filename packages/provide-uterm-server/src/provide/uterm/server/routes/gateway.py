#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The two doors of an SSH gateway that are no socket (``docs/ard-ssh-gateway-login.md``).

They open to a pass alone, which ``app.gateways`` has judged by the time a
request comes here. A server without gateways does not have them.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any, cast

from fastapi import APIRouter, HTTPException, Request

from provide.uterm.server.routes._helpers import authz, registry

if TYPE_CHECKING:
    from provide.uterm.server.gateway_login import GatewayLogin


def create_gateway_router() -> APIRouter:
    """Return the router of ``/api/gateway``."""
    router = APIRouter(prefix="/api/gateway")
    router.add_api_route("/key", gateway_key, methods=["POST"])
    router.add_api_route("/sessions", gateway_sessions, methods=["GET"])
    return router


async def gateway_key(request: Request) -> dict[str, bool]:
    """Whether the key would open anything now."""
    return {"known": _login(request) is not None}


async def gateway_sessions(request: Request) -> dict[str, Any]:
    """Who the person is, and the sessions they may open."""
    login = cast("GatewayLogin", _login(request))
    judge, principal = authz(request), login.principal
    sessions = [
        {"session_id": definition.session_id, "display_name": definition.display_name}
        for _status, definition in await registry(request).list_sessions_with_definitions()
        if await judge.can_read_session(principal, definition)
    ]
    return {
        "subject": principal.subject_id,
        "role": login.role,
        "sessions": sorted(sessions, key=lambda session: session["session_id"]),
    }


def _login(request: Request) -> GatewayLogin | None:
    """The login of a request that came with a pass; anybody else is refused, signed in or not."""
    state = request.scope["state"]
    if "uterm_gateway_login" not in state:
        raise HTTPException(status_code=401, detail="authentication required")
    return cast("GatewayLogin | None", state["uterm_gateway_login"])
