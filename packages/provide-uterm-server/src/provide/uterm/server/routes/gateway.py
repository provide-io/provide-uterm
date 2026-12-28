#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The two doors of an SSH gateway that are no socket (``docs/decisions/ard-ssh-gateway-login.md``).

They open to a pass alone, which ``app.gateways`` has judged by the time a
request comes here. A server without gateways does not have them.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from fastapi import APIRouter, HTTPException, Request

from provide.uterm.server.routes._helpers import authz, registry

if TYPE_CHECKING:
    from provide.uterm.server.gateway_login import GatewayLogin


def create_gateway_router() -> APIRouter:
    """Return the router of ``/api/gateway``."""
    router = APIRouter(prefix="/api/gateway")
    # Not methods=[...]: Starlette upper-cases those, and GET is the default, so
    # that a mutant of either could not be told from it.
    router.post("/key")(gateway_key)
    router.get("/sessions")(gateway_sessions)
    return router


async def gateway_key(request: Request) -> dict[str, bool]:
    """Whether the key would open anything now."""
    return {"known": _login(request) is not None}


async def gateway_sessions(request: Request) -> dict[str, Any]:
    """Who the person is, and the sessions they may open."""
    login: GatewayLogin = _login(request)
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


def _login(request: Request) -> Any:
    """The login of a request that came with a pass; anybody else is refused, signed in or not.

    A key that opens nothing has none, and is let in to ``/key`` only.
    """
    state = request.scope["state"]
    if "uterm_gateway_login" not in state:
        raise HTTPException(status_code=401, detail="authentication required")
    return state["uterm_gateway_login"]
