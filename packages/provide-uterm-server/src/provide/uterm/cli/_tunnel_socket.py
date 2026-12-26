#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The near end of a tunnel, for ``uterm share`` and ``uterm tunnel``."""

from __future__ import annotations

import sys
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator

    from websockets.asyncio.client import ClientConnection


class TunnelSocket:
    """Messages through a tunnel. Both ways raise ``ConnectionError`` once it has ended."""

    def __init__(self, socket: ClientConnection) -> None:
        self._socket = socket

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
            "error: missing dependency — websockets\ninstall the cli extra: pip install 'provide-uterm[cli]'",
            file=sys.stderr,
        )
        sys.exit(1)

    headers = {"Authorization": f"Bearer {worker_token}"} if worker_token else {}
    async with (
        unquoted(ws_endpoint),
        websockets.connect(ws_endpoint, additional_headers=headers, create_connection=NoRedirectConnection) as ws,
    ):
        yield TunnelSocket(ws)
