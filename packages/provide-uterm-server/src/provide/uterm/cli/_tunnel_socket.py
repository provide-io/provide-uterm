#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The near end of a tunnel, for ``uterm share`` and ``uterm tunnel``."""

from __future__ import annotations

import sys
from contextlib import asynccontextmanager, suppress
from datetime import UTC, datetime
from typing import TYPE_CHECKING, Any, NoReturn

from provide.uterm.json_nesting import loads
from provide.uterm.server.ssh_key_text import without_controls

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator

    from websockets.asyncio.client import ClientConnection
    from websockets.exceptions import InvalidStatus
    from websockets.sync.client import ClientConnection as SyncClientConnection


def say_how_long(tunnel_info: dict[str, Any]) -> None:
    """Say until when the links of a new tunnel let somebody in, if the server has said it."""
    ends = tunnel_info.get("expires_at")
    if isinstance(ends, bool) or not isinstance(ends, int | float):
        return
    # What is no time on this machine is not worth failing over.
    with suppress(ValueError, OverflowError, OSError):
        until = datetime.fromtimestamp(ends, UTC).astimezone()
        print(f"  Whoever opens a link may stay until {until:%Y-%m-%d %H:%M %Z}.")


def why_ended(socket: ClientConnection | SyncClientConnection) -> str:
    """What the server said when it closed *socket*; often nothing at all."""
    # It is shown in a terminal, and it is not this program that has written it.
    return without_controls(socket.close_reason or "").strip()


def why_refused(refusal: InvalidStatus) -> str:
    """What the server answered instead of opening a connection: its reason, or the status alone."""
    try:
        detail = loads(refusal.response.body or b"")["detail"]
    except (ValueError, KeyError, TypeError):
        detail = None
    said = without_controls(detail).strip() if isinstance(detail, str) else ""
    return said or f"HTTP {refusal.response.status_code}"


def say_refused(refusal: InvalidStatus) -> NoReturn:
    """Leave, and say why the server does not open the tunnel."""
    print(f"error: the server does not open the tunnel: {why_refused(refusal)}", file=sys.stderr)
    sys.exit(1)


def say_ended(why: str | None) -> NoReturn:
    """Leave, and say that it was the server that ended the tunnel."""
    print("error: the server has ended the tunnel" + (f": {why}" if why else ""), file=sys.stderr)
    sys.exit(1)


class TunnelSocket:
    """Messages through a tunnel. Both ways raise ``ConnectionError`` once it has ended."""

    def __init__(self, socket: ClientConnection) -> None:
        self._socket = socket

    @property
    def why(self) -> str:
        return why_ended(self._socket)

    async def send(self, message: bytes) -> None:
        from websockets import ConnectionClosed

        try:
            await self._socket.send(message)
        except ConnectionClosed as exc:
            raise ConnectionError(str(exc)) from exc

    async def recv(self) -> bytes:
        from websockets import ConnectionClosed

        try:
            message = await self._socket.recv()
        except ConnectionClosed as exc:
            raise ConnectionError(str(exc)) from exc
        return message.encode() if isinstance(message, str) else message


@asynccontextmanager
async def tunnel_socket(ws_endpoint: str, worker_token: str) -> AsyncGenerator[TunnelSocket]:
    """Connect to *ws_endpoint*, and close the connection afterwards."""
    try:
        import websockets

        from provide.uterm.transports.ws_dial import NoRedirectConnection, unquoted
    except ImportError:
        print(
            "error: missing dependency — websockets\ninstall the cli extra: pip install 'provide-uterm-server[cli]'",
            file=sys.stderr,
        )
        sys.exit(1)

    headers = {"Authorization": f"Bearer {worker_token}"} if worker_token else {}
    async with unquoted(ws_endpoint):
        try:
            ws = await websockets.connect(
                ws_endpoint, additional_headers=headers, create_connection=NoRedirectConnection
            )
        except websockets.InvalidStatus as exc:
            say_refused(exc)
        async with ws:
            yield TunnelSocket(ws)
