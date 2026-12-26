#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What came before a telnet connection was lost can still be read."""

from __future__ import annotations

import asyncio
import socket
import struct
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager

import pytest
from provide.uterm.transport_close import TransportClosedError

from provide.uterm.transports.telnet_transport import TelnetTransport

LOCALHOST = "127.0.0.1"
LAST = b"last words"


@asynccontextmanager
async def _lost(*, reset: bool) -> AsyncIterator[TelnetTransport]:
    """A transport whose peer has said its last words and gone."""

    async def serve(_reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        writer.write(LAST)
        await writer.drain()
        await asyncio.sleep(0.05)
        if reset:
            linger = struct.pack("ii", 1, 0)
            writer.get_extra_info("socket").setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, linger)
        writer.close()

    async with await asyncio.start_server(serve, LOCALHOST, 0) as server:
        transport = TelnetTransport()
        await transport.connect(LOCALHOST, server.sockets[0].getsockname()[1])
        try:
            await asyncio.sleep(0.2)
            yield transport
        finally:
            await transport.disconnect()


async def _type_until_it_fails(transport: TelnetTransport) -> None:
    with pytest.raises(TransportClosedError, match="Send failed"):
        for _ in range(20):
            await transport.send(b"x")
            await asyncio.sleep(0.02)


@pytest.mark.parametrize("reset", [False, True])
async def test_a_failed_send_leaves_what_came_before_it_to_be_read(reset: bool) -> None:
    async with _lost(reset=reset) as transport:
        await _type_until_it_fails(transport)
        assert not transport.is_connected()
        assert await transport.receive(4, 100) == LAST[:4]
        assert await transport.receive(4096, 100) == LAST[4:]
        with pytest.raises(TransportClosedError):
            await transport.receive(4096, 100)
        with pytest.raises(ConnectionError, match="Not connected"):
            await transport.receive(4096, 100)


async def test_a_reset_is_told_once_what_came_before_it_is_read() -> None:
    async with _lost(reset=True) as transport:
        assert await transport.receive(4096, 100) == LAST
        with pytest.raises(TransportClosedError, match="Connection lost"):
            await transport.receive(4096, 100)


async def test_after_a_failed_send_a_disconnect_forgets_the_rest() -> None:
    async with _lost(reset=True) as transport:
        await _type_until_it_fails(transport)
        await transport.disconnect()
        with pytest.raises(ConnectionError, match="Not connected"):
            await transport.receive(4096, 100)
