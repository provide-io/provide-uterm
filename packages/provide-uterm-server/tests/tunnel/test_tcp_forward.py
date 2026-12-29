#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The connections of ``uterm tunnel``: one at a time, and none gets what was for another."""

from __future__ import annotations

import asyncio
import contextlib
import socket
import struct
from collections.abc import AsyncIterator, Callable
from unittest.mock import Mock

import pytest
from websockets.asyncio.server import ServerConnection, serve

from provide.uterm.cli._tcp_forward import TcpForward
from provide.uterm.cli._tunnel_socket import tunnel_socket
from provide.uterm.cli.tunnel import _run_tunnel
from provide.uterm.tunnel.protocol import CHANNEL_DATA, CHANNEL_TCP, FLAG_EOF, encode_frame

EOF_FRAME = encode_frame(CHANNEL_TCP, b"", flags=FLAG_EOF)
LIMIT_S = 20


@pytest.fixture(autouse=True)
async def _limit() -> AsyncIterator[None]:
    async with asyncio.timeout(LIMIT_S):
        yield


class _FarEnd:
    """The other end of the tunnel, and a local port on it."""

    def __init__(self, **limits: float) -> None:
        self.sent: list[bytes] = []
        self.port = 0
        self._inbox: asyncio.Queue[bytes | None] = asyncio.Queue()
        self.forward = TcpForward(self._send, self._recv, **limits)

    async def _send(self, message: bytes) -> None:
        self.sent.append(message)

    async def _recv(self) -> bytes:
        message = await self._inbox.get()
        if message is None:
            raise ConnectionError("the tunnel is closed")
        return message

    def says(self, *data: bytes) -> None:
        for one in data:
            self._inbox.put_nowait(encode_frame(CHANNEL_TCP, one))

    def gives(self, message: bytes | None) -> None:
        self._inbox.put_nowait(message)

    async def heard(self, *messages: bytes) -> None:
        """Wait until exactly *messages* have come, and start anew."""
        while len(self.sent) < len(messages):
            await asyncio.sleep(0.001)
        assert self.sent == list(messages)
        self.sent.clear()

    async def client(self) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        return await asyncio.open_connection("127.0.0.1", self.port)


@contextlib.asynccontextmanager
async def _far_end(**limits: float) -> AsyncIterator[_FarEnd]:
    far = _FarEnd(**limits)
    running = asyncio.create_task(far.forward.run())
    server = await asyncio.start_server(far.forward.serve, "127.0.0.1", 0)
    far.port = server.sockets[0].getsockname()[1]
    try:
        yield far
    finally:
        far.gives(None)
        await running
        server.close()
        await server.wait_closed()


async def test_nobody_gets_what_was_for_an_earlier_connection() -> None:
    async with _far_end(linger_s=0.05) as far:
        _, first = await far.client()
        first.write(b"one")
        await far.heard(encode_frame(CHANNEL_TCP, b"one"))
        first.close()
        # The far end has said nothing for so long that this one's turn is over.
        await far.heard(EOF_FRAME)
        await asyncio.sleep(0.2)
        far.says(b"late")
        while not far._inbox.empty():
            await asyncio.sleep(0.001)
        reader, second = await far.client()
        second.write(b"two")
        await far.heard(encode_frame(CHANNEL_TCP, b"two"))
        far.says(b"for the second")
        far.gives(EOF_FRAME)
        assert await reader.read() == b"for the second"
        second.close()


async def test_connections_have_their_turns() -> None:
    async with _far_end() as far:
        first_reader, first = await far.client()
        first.write(b"one")
        await far.heard(encode_frame(CHANNEL_TCP, b"one"))
        second_reader, second = await far.client()
        second.write(b"two")
        await asyncio.sleep(0.05)
        assert far.sent == []
        far.says(b"for the first")
        far.gives(EOF_FRAME)
        assert await first_reader.read() == b"for the first"
        # The first has been ended by the far end: the channel is the second's now.
        await far.heard(encode_frame(CHANNEL_TCP, b"two"))
        far.says(b"for the second")
        far.gives(EOF_FRAME)
        assert await second_reader.read() == b"for the second"
        first.close()
        second.close()


async def test_the_far_end_answers_after_the_last_word() -> None:
    async with _far_end() as far:
        reader, writer = await far.client()
        writer.write(b"question")
        writer.write_eof()
        await far.heard(encode_frame(CHANNEL_TCP, b"question"), EOF_FRAME)
        far.says(b"ans", b"wer")
        far.gives(EOF_FRAME)
        assert await reader.read() == b"answer"
        writer.close()


async def test_the_far_end_has_as_long_as_it_goes_on_talking() -> None:
    async with _far_end(linger_s=0.3) as far:
        reader, writer = await far.client()
        writer.write_eof()
        await far.heard(EOF_FRAME)
        for _ in range(5):
            await asyncio.sleep(0.1)
            far.says(b".")
        assert await reader.read() == b"....."
        writer.close()


async def test_a_connection_that_breaks_makes_room() -> None:
    async with _far_end() as far:
        _, first = await far.client()
        first.write(b"one")
        await far.heard(encode_frame(CHANNEL_TCP, b"one"))
        # Closed with a reset, as by a program that is killed.
        first.get_extra_info("socket").setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        first.transport.abort()
        await far.heard(EOF_FRAME)
        _, second = await far.client()
        second.write(b"two")
        await far.heard(encode_frame(CHANNEL_TCP, b"two"))
        second.close()


async def test_one_that_takes_nothing_is_given_up() -> None:
    async with _far_end(write_timeout_s=0.1) as far:
        _, stuck = await far.client()
        stuck.write(b"one")
        await far.heard(encode_frame(CHANNEL_TCP, b"one"))
        # More than any buffer on the way holds, and nobody reads it.
        far.says(*[bytes(1 << 20)] * 32)
        await far.heard(EOF_FRAME)
        _, second = await far.client()
        second.write(b"two")
        await far.heard(encode_frame(CHANNEL_TCP, b"two"))
        stuck.close()
        second.close()


async def test_only_the_channel_for_tcp_is_written() -> None:
    async with _far_end() as far:
        reader, writer = await far.client()
        writer.write(b"one")
        await far.heard(encode_frame(CHANNEL_TCP, b"one"))
        far.gives(encode_frame(CHANNEL_DATA, b"typed"))
        far.gives(b"")
        far.gives(b"\x02")
        far.says(b"data")
        far.gives(EOF_FRAME)
        assert await reader.read() == b"data"
        writer.close()


async def test_all_end_with_the_tunnel() -> None:
    async with _far_end() as far:
        first_reader, first = await far.client()
        first.write(b"one")
        await far.heard(encode_frame(CHANNEL_TCP, b"one"))
        second_reader, second = await far.client()
        await asyncio.sleep(0.05)
        far.gives(None)
        for reader in (first_reader, second_reader):
            with contextlib.suppress(ConnectionError):
                assert await reader.read() == b""
        late_reader, late = await far.client()
        with contextlib.suppress(ConnectionError):
            assert await late_reader.read() == b""
        for writer in (first, second, late):
            writer.close()


def _free_port() -> int:
    with socket.socket() as one:
        one.bind(("127.0.0.1", 0))
        return int(one.getsockname()[1])


async def _tunnel(serving: Callable[[ServerConnection], object], port: int) -> bool:
    async with serve(serving, "127.0.0.1", 0) as server:  # type: ignore[arg-type]
        address = server.sockets[0].getsockname()  # type: ignore[index]
        return await _run_tunnel(f"ws://127.0.0.1:{address[1]}/tunnel/t", "", port)


async def test_the_command_forwards_its_port_and_ends_with_the_tunnel() -> None:
    port = _free_port()
    heard: list[str | bytes] = []

    async def serving(connection: ServerConnection) -> None:
        heard.append(await connection.recv())
        reader, writer = None, None
        while writer is None:
            with contextlib.suppress(ConnectionRefusedError):
                reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"hello")
        heard.append(await connection.recv())
        await connection.send(encode_frame(CHANNEL_TCP, b"back"))
        assert await reader.readexactly(4) == b"back"
        await connection.send("a text, which says nothing here")
        await connection.close()
        with contextlib.suppress(ConnectionError):
            assert await reader.read() == b""
        writer.close()

    await _tunnel(serving, port)
    assert b'"type":"open"' in bytes(heard[0]).replace(b" ", b"")  # type: ignore[arg-type]
    assert heard[1:] == [encode_frame(CHANNEL_TCP, b"hello")]


async def test_the_command_is_stopped_while_a_connection_is_on() -> None:
    port = _free_port()
    opened = asyncio.Event()

    async def serving(connection: ServerConnection) -> None:
        opened.set()
        await connection.wait_closed()

    tunnel = asyncio.create_task(_tunnel(serving, port))
    await opened.wait()
    writer = None
    while writer is None:
        with contextlib.suppress(ConnectionRefusedError):
            _, writer = await asyncio.open_connection("127.0.0.1", port)
    await asyncio.sleep(0.05)
    tunnel.cancel()
    with pytest.raises(asyncio.CancelledError):
        await tunnel
    writer.close()


async def test_a_tunnel_that_has_ended_takes_and_gives_nothing() -> None:
    async def serving(connection: ServerConnection) -> None:
        await connection.send("a text")
        await connection.close()

    async with serve(serving, "127.0.0.1", 0) as server:
        port = server.sockets[0].getsockname()[1]  # type: ignore[index]
        async with tunnel_socket(f"ws://127.0.0.1:{port}/tunnel/t", "") as tunnel:
            assert await tunnel.recv() == b"a text"
            with pytest.raises(ConnectionError):
                await tunnel.recv()
            with pytest.raises(ConnectionError):
                await tunnel.send(b"more")


async def test_a_local_connection_accepted_after_tunnel_shutdown_is_closed_without_reading() -> None:
    far = _FarEnd()
    far.gives(None)
    await far.forward.run()
    reader = Mock(spec=asyncio.StreamReader)
    writer = Mock(spec=asyncio.StreamWriter)
    await far.forward.serve(reader, writer)
    reader.read.assert_not_called()
    writer.close.assert_called_once_with()
    writer.wait_closed.assert_awaited_once_with()
    assert not far.sent
