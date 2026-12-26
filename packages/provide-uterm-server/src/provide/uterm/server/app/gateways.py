#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""People who log in through an SSH gateway: what a server needs for it, and its doors."""

from __future__ import annotations

import asyncio
import contextlib
import time
from typing import TYPE_CHECKING, Any

from fastapi import HTTPException

from provide.telemetry import get_logger
from provide.uterm.control.plane.sqlite.connection import resolve_database_path
from provide.uterm.server.app.auth import _is_loopback_host
from provide.uterm.server.app.ws_denial import WebSocketAuthDenied

if TYPE_CHECKING:
    from collections.abc import Callable

    from starlette.requests import HTTPConnection

    from provide.uterm.server.bridge.identity import Principal
    from provide.uterm.server.gateway_login import GatewayLogin, GatewayLogins
    from provide.uterm.server.models import ServerConfig

logger = get_logger(__name__)

# Where the login of a request is kept. It is there, and None, at the door
# ``key`` for a key that opens nothing.
_LOGIN = "uterm_gateway_login"
_REFUSALS = {401: "authentication required", 429: "too many requests"}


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
            logins.opened(login)
    return True


def _knock(connection: HTTPConnection, authorization: list[str]) -> Any:
    from provide.uterm.server.gateway_login import Knock, door_of
    from provide.uterm.server.viewer_revocation import _route_path

    scope = connection.scope
    return Knock(
        authorization=authorization,
        other_credentials="cookie" in connection.headers or "x-api-key" in connection.headers,
        door=door_of(scope["type"], scope.get("method", ""), _route_path(scope)),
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


class GatewaySocketGuard:
    """End a socket that was opened through a gateway as soon as its key ends.

    ASGI middleware rather than a ``close`` from outside: a close waits for the
    other end to agree, and until it does the socket goes on being read. Here
    the route sees a disconnect at once, does what it does for any, the release
    of a lease included, and only then is the other end told.
    """

    def __init__(self, app: Any, logins: GatewayLogins) -> None:
        self.app = app
        self._logins = logins

    async def __call__(self, scope: Any, receive: Any, send: Any) -> None:
        if scope["type"] != "websocket":
            await self.app(scope, receive, send)
            return
        # The same mapping that ``connection.state`` writes to.
        state: dict[str, Any] = scope.setdefault("state", {})
        sent: set[str] = set()

        def login() -> GatewayLogin | None:
            found: GatewayLogin | None = state.get(_LOGIN)
            return found

        async def guarded_receive() -> Any:
            opened = login()
            if opened is None or "websocket.accept" not in sent:
                return await receive()
            message = asyncio.ensure_future(receive())
            ended = asyncio.ensure_future(opened.ended.wait())
            try:
                await asyncio.wait({message, ended}, return_when=asyncio.FIRST_COMPLETED)
                if not opened.ended.is_set():
                    return message.result()
            finally:
                message.cancel()
                ended.cancel()
            return {"type": "websocket.disconnect", "code": 1005}

        async def guarded_send(message: Any) -> None:
            opened = login()
            if opened is not None and opened.ended.is_set():
                return
            sent.add(message["type"])
            await send(message)

        try:
            await self.app(scope, guarded_receive, guarded_send)
        finally:
            opened = login()
            if opened is not None:
                self._logins.closed(opened)
                if opened.ended.is_set() and "websocket.close" not in sent:
                    from provide.uterm.server.gateway_login import KEY_ENDED_CLOSE_CODE

                    # Whoever has gone away already need not be told.
                    with contextlib.suppress(Exception):
                        await send(
                            {"type": "websocket.close", "code": KEY_ENDED_CLOSE_CODE, "reason": opened.close_reason}
                        )
