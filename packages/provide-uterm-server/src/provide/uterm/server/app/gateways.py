#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""People who log in through an SSH gateway: what a server needs for it, and its doors."""

from __future__ import annotations

import time
from typing import TYPE_CHECKING, Any

from fastapi import HTTPException

from provide.telemetry import get_logger
from provide.uterm.control.plane.sqlite.connection import resolve_database_path
from provide.uterm.server.app.auth import _is_loopback_host
from provide.uterm.server.app.open_doors import route_path
from provide.uterm.server.app.ws_denial import WebSocketAuthDenied
from provide.uterm.server.withdrawal import VISIT

if TYPE_CHECKING:
    from collections.abc import Callable

    from starlette.requests import HTTPConnection

    from provide.uterm.server.bridge.identity import Principal
    from provide.uterm.server.gateway_login import GatewayLogins
    from provide.uterm.server.models import ServerConfig

logger = get_logger(__name__)

# Where the login of a request is kept. It is there, and None, at the door
# ``key`` for a key that opens nothing.
_LOGIN = "uterm_gateway_login"
_REFUSALS = {
    401: "authentication required",
    429: "too many requests",
    503: "the server has just started: try again in a moment",
}


def _validate_gateways(config: ServerConfig) -> None:
    """Refuse a server that could not keep what it promises a gateway.

    A pass names the server it is for, so the server has to know its own
    address for certain; and a key that is forgotten at a restart is one that
    could be registered again by somebody else.
    """
    if not config.auth.gateways:
        return
    from provide.uterm.server.gateway_pass import is_safe_origin, pass_audience

    server = config.server
    if not server.names_public_address:
        raise ValueError(
            "auth.gateways needs server.public_base_url written out: a gateway's pass names the server "
            "it is for (--host and --port replace the address by one that is made up)"
        )
    try:
        origin = pass_audience(server.public_base_url)
    except ValueError as exc:
        raise ValueError(f"auth.gateways: server.public_base_url {exc}") from None
    if not is_safe_origin(origin):
        raise ValueError("auth.gateways needs server.public_base_url to be https, unless its host is loopback")
    if _is_loopback_host(server.host):
        return
    plane = config.control_plane
    if plane.backend != "sqlite" or resolve_database_path(str(plane.database_url)) == ":memory:":
        raise ValueError(
            "auth.gateways on a non-loopback bind needs control_plane.backend='sqlite' with a "
            "control_plane.database_url on disk: registered keys must survive a restart"
        )


def _build_gateway_logins(
    config: ServerConfig,
    control_plane: Any,
    session_tenant: Callable[[str], str | None],
    *,
    clock: Callable[[], float] = time.time,
) -> GatewayLogins | None:
    """What lets people in through the configured gateways; None if there are none."""
    if not config.auth.gateways:
        return None
    from provide.uterm.server.gateway_login import GatewayLogins
    from provide.uterm.server.ssh_keys import SshKeys

    keys = SshKeys(control_plane, max_idle_days=config.auth.ssh_key_max_idle_days, clock=clock)
    return GatewayLogins(config.auth, config.server.public_base_url, keys, clock=clock, session_tenant=session_tenant)


async def admit_through_gateway(
    connection: HTTPConnection, logins: GatewayLogins | None, inc_metric: Callable[[str], None]
) -> bool:
    """Judge the pass that *connection* carries; False if it carries none.

    A request with a pass is never judged by anything else it brings, and with a
    pass that is no good, or away from the doors, it is refused.
    """
    if logins is None:
        return False
    from provide.uterm.server.gateway_login import KnockRefusedError
    from provide.uterm.server.gateway_pass import carries_pass

    authorization = connection.headers.getlist("authorization")
    if not carries_pass(authorization):
        return False
    try:
        login = await logins.admit(_knock(connection, authorization))
    except KnockRefusedError as exc:
        logger.info("gateway_login_refused status=%d", exc.status)
        detail = _REFUSALS[exc.status]
        surface = "ws" if connection.scope["type"] == "websocket" else "http"
        inc_metric(f"auth_failures_{surface}_total")
        if surface == "ws":
            raise WebSocketAuthDenied(exc.status, detail) from None
        raise HTTPException(status_code=exc.status, detail=detail) from None
    setattr(connection.state, _LOGIN, login)
    if login is not None:
        connection.state.uterm_principal = login.principal
        if login.said.session_id is not None:
            logins.opened(login, getattr(connection.state, VISIT))
    return True


# What else a request can log in with.
_OTHER_CREDENTIALS = ("cookie", "x-api-key")


def _knock(connection: HTTPConnection, authorization: list[str]) -> Any:
    from provide.uterm.server.gateway_login import Knock, door_of

    scope = connection.scope
    return Knock(
        authorization=authorization,
        other_credentials=any(name in connection.headers for name in _OTHER_CREDENTIALS),
        door=door_of(scope["type"], scope.get("method"), route_path(scope)),
        peer=connection.client.host if connection.client is not None else "",
    )


async def follow_sign_in(connection: HTTPConnection, principal: Principal, logins: GatewayLogins | None) -> None:
    """Let the SSH keys of whoever just signed in follow them."""
    # An API key is no sign-in, whatever name an identity provider gives its holder.
    if logins is None or "x-api-key" in connection.headers:
        return
    try:
        await logins.keys.signed_in(principal)
    except Exception:
        # Their request goes on. The next one tries again.
        logger.error("ssh_keys_sign_in_failed", exc_info=True)
