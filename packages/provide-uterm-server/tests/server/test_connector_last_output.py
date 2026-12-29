#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the other end said last is shown, also when somebody types after it has gone."""

from __future__ import annotations

import asyncio
import json
import socket
import struct
from collections.abc import AsyncIterator, Awaitable, Callable
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from provide.uterm.server.connectors import base
from provide.uterm.server.connectors.base import SessionConnector
from provide.uterm.server.connectors.ssh import SshSessionConnector
from provide.uterm.server.connectors.telnet import TelnetSessionConnector
from provide.uterm.server.connectors.websocket import WebSocketSessionConnector

LOCALHOST = "127.0.0.1"
LAST = "last words"


@asynccontextmanager
async def _telnet(*, reset: bool) -> AsyncIterator[SessionConnector]:
    async def serve(_reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        writer.write(LAST.encode())
        await writer.drain()
        await asyncio.sleep(0.05)
        if reset:
            linger = struct.pack("ii", 1, 0)
            writer.get_extra_info("socket").setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, linger)
        writer.close()

    async with await asyncio.start_server(serve, LOCALHOST, 0) as server:
        yield TelnetSessionConnector("s", "s", {"host": LOCALHOST, "port": server.sockets[0].getsockname()[1]})


@asynccontextmanager
async def _telnet_closed() -> AsyncIterator[SessionConnector]:
    async with _telnet(reset=False) as connector:
        yield connector


@asynccontextmanager
async def _telnet_reset() -> AsyncIterator[SessionConnector]:
    async with _telnet(reset=True) as connector:
        yield connector


@asynccontextmanager
async def _ssh() -> AsyncIterator[SessionConnector]:
    asyncssh = pytest.importorskip("asyncssh")

    class Server(asyncssh.SSHServer):  # type: ignore[misc, name-defined]
        def begin_auth(self, _username: str) -> bool:
            return False

    async def program(process: Any) -> None:
        process.stdout.write(LAST)
        process.exit(0)

    key = asyncssh.generate_private_key("ssh-ed25519")
    async with await asyncssh.create_server(
        Server, LOCALHOST, 0, server_host_keys=[key], process_factory=program
    ) as server:
        config = {"host": LOCALHOST, "port": server.sockets[0].getsockname()[1], "username": "u", "password": "p"}
        yield SshSessionConnector("s", "s", {**config, "insecure_no_host_check": True})


@asynccontextmanager
async def _websocket() -> AsyncIterator[SessionConnector]:
    from websockets.asyncio.server import serve

    async def program(ws: Any) -> None:
        await ws.send(LAST)
        await ws.close()

    async with serve(program, LOCALHOST, 0) as server:
        yield WebSocketSessionConnector("s", "s", {"url": f"ws://{LOCALHOST}:{server.sockets[0].getsockname()[1]}/"})


PEERS = [_telnet_closed, _telnet_reset, _ssh, _websocket]


@pytest.mark.parametrize("peer", PEERS)
@pytest.mark.parametrize("typed", [0, 1, 3])
async def test_the_last_words_of_one_that_has_gone_are_shown(
    peer: Callable[[], Any],
    typed: int,
) -> None:
    async with peer() as connector:
        await connector.start()
        try:
            await asyncio.sleep(0.3)
            said: list[dict[str, Any]] = []
            for _ in range(typed):
                said += await connector.handle_input("x")
                await asyncio.sleep(0.05)
            for _ in range(20):
                if not connector.is_connected():
                    break
                said += await connector.poll_messages()
            assert not connector.is_connected()
            assert "".join(message["data"] for message in said if message["type"] == "term") == LAST
            assert LAST in (await connector.get_snapshot())["screen"]
        finally:
            await connector.stop()


GONE = ConnectionResetError("gone")


async def _fake_telnet(reads: list[Any]) -> SessionConnector:
    transport = MagicMock(connect=AsyncMock(), disconnect=AsyncMock(), send=AsyncMock(side_effect=GONE))
    transport.peer_ip.return_value = None
    transport.receive = AsyncMock(side_effect=[*(read.encode() if isinstance(read, str) else read for read in reads)])
    connector = TelnetSessionConnector("s", "s", {"host": LOCALHOST, "port": 1})
    connector._transport = transport
    await connector.start()
    return connector


async def _fake_ssh(reads: list[Any]) -> SessionConnector:
    connector = SshSessionConnector("s", "s", {"host": LOCALHOST, "username": "u", "insecure_no_host_check": True})
    connector._conn = MagicMock(wait_closed=AsyncMock())
    connector._stdin = MagicMock(drain=AsyncMock(side_effect=GONE))
    connector._stdout = MagicMock(read=AsyncMock(side_effect=reads))
    connector._connected = True
    return connector


async def _fake_websocket(reads: list[Any]) -> SessionConnector:
    connector = WebSocketSessionConnector("s", "s", {"url": f"ws://{LOCALHOST}/"})
    connector._ws = MagicMock(send=AsyncMock(side_effect=GONE), recv=AsyncMock(side_effect=reads), close=AsyncMock())
    connector._connected = True
    return connector


FAKES = [_fake_telnet, _fake_ssh, _fake_websocket]


@pytest.mark.parametrize("fake", FAKES)
async def test_a_failed_write_reads_to_the_end_and_ends_the_session(
    fake: Callable[[list[Any]], Awaitable[SessionConnector]],
) -> None:
    connector = await fake(["one ", "two ", "three", GONE])
    said = await connector.handle_input("x")
    assert not connector.is_connected()
    assert [message["data"] for message in said if message["type"] == "term"] == ["one ", "two ", "three"]
    assert said[-1]["type"] == "snapshot"
    assert "one two three" in said[-1]["screen"]
    assert "Sent" not in said[-1]["screen"]
    assert await connector.poll_messages() == []


@pytest.mark.parametrize("fake", FAKES)
async def test_one_that_never_ends_is_given_up_after_a_failed_write(
    fake: Callable[[list[Any]], Awaitable[SessionConnector]], monkeypatch: pytest.MonkeyPatch
) -> None:
    connector = await fake([])

    async def quiet() -> list[dict[str, Any]]:
        await asyncio.sleep(0)
        return []

    monkeypatch.setattr(base, "LAST_OUTPUT_S", 0.05)
    monkeypatch.setattr(connector, "poll_messages", quiet)
    said = await asyncio.wait_for(connector.handle_input("x"), 5)
    assert not connector.is_connected()
    assert [message["type"] for message in said] == ["snapshot"]


@pytest.mark.parametrize("fake", FAKES)
async def test_what_is_typed_into_an_ended_session_goes_nowhere(
    fake: Callable[[list[Any]], Awaitable[SessionConnector]],
) -> None:
    connector = await fake([GONE])
    await connector.poll_messages()
    assert not connector.is_connected()
    assert [message["type"] for message in await connector.handle_input("x")] == ["snapshot"]


async def test_ssh_host_check_warning_contains_only_operator_guidance() -> None:
    contract = Path(__file__).resolve().parents[4] / "spec/connector_diagnostics.json"
    event = "ssh_connector_no_known_hosts"
    with patch("provide.uterm.server.connectors.ssh.logger") as logger:
        await _fake_ssh([])
    logger.warning.assert_called_once_with(event, **json.loads(contract.read_text(encoding="utf-8"))[event])


@pytest.mark.parametrize("fake", FAKES)
async def test_connector_failures_keep_transport_details_private(
    fake: Callable[[list[Any]], Awaitable[SessionConnector]], caplog: pytest.LogCaptureFixture
) -> None:
    connector = await fake([GONE])
    caplog.clear()
    await connector.handle_input("x")
    kind = type(connector).__name__.removesuffix("SessionConnector").lower()
    assert f"{kind}_connector_send_failed" in caplog.text
    if kind != "websocket":
        assert f"{kind}_connector_receive_failed" in caplog.text
    assert str(GONE) not in caplog.text
