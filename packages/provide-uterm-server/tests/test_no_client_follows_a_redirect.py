#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a client carries is for the server it was given, and for none that one names."""

from __future__ import annotations

import asyncio
import re
from collections.abc import Awaitable, Callable
from contextlib import asynccontextmanager
from http import HTTPStatus
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock, patch

import pytest
from websockets.asyncio.server import serve
from websockets.datastructures import Headers
from websockets.http11 import Response

from provide.uterm.client.control_ws import connect_async_ws
from provide.uterm.client.hijack import HijackClient
from provide.uterm.gateway._gateway import _pipe_ws
from provide.uterm.server.bridge.worker_link import TermBridge
from provide.uterm.server.connectors.websocket import WebSocketSessionConnector
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.runtime import HostedSessionRuntime
from provide.uterm.transports.ws_transport import WebSocketTransport
from provide.uterm.ws_session import connect_ws

_TIMEOUT_S = 5.0
_HEADERS = {"Authorization": "Bearer token"}

# Opens a WebSocket of its own at the host and port, and gives what went wrong.
Dial = Callable[[str], Awaitable[str]]


def _said(error: BaseException | None) -> str:
    """Everything *error* and what led to it say."""
    return "" if error is None else f"{error} | {_said(error.__cause__)}"


async def _failure(dialled: Awaitable[object]) -> str:
    with pytest.raises(Exception) as caught:
        await dialled
    return _said(caught.value)


async def _transport(at: str) -> str:
    return await _failure(WebSocketTransport().connect("", 0, url=f"ws://{at}/", additional_headers=_HEADERS))


async def _session(at: str) -> str:
    return await _failure(connect_ws(f"ws://{at}/", additional_headers=_HEADERS))


async def _control_socket(at: str) -> str:
    return await _failure(connect_async_ws(f"ws://{at}/", additional_headers=_HEADERS).__aenter__())


async def _gateway(at: str) -> str:
    return await _failure(_pipe_ws(MagicMock(), MagicMock(), f"ws://{at}/", token_holder=[{"token": "resume"}]))


async def _connector(at: str) -> str:
    url = f"ws://user:pw@{at}/"  # pragma: allowlist secret
    return await _failure(WebSocketSessionConnector("s", "s", {"url": url}).start())


async def _worker_link(at: str) -> str:
    """It goes on trying, so what it logs is what there is of the error."""
    link = TermBridge(MagicMock(), "w", f"http://{at}")
    failed = asyncio.Event()
    with patch("provide.uterm.server.bridge.worker_link.logger") as logger:
        logger.warning.side_effect = lambda *_: failed.set()
        await link.start()
        await failed.wait()
        await link.stop()
    template, *values = logger.warning.call_args_list[0].args
    return str(template % tuple(values))


async def _hosted_session(at: str) -> str:
    definition = SessionDefinition(session_id="s", display_name="s", connector_type="shell", auto_start=False)
    session = HostedSessionRuntime(definition, public_base_url=f"http://{at}", recording=RecordingConfig())
    connector = SimpleNamespace(is_connected=lambda: True, stop=AsyncMock())
    with patch.object(session, "_start_connector", AsyncMock(return_value=connector)):
        await session.start()
        while (error := session.status().last_error) is None:
            await asyncio.sleep(0.005)
        await session.stop()
    return error


SOCKETS: list[Dial] = [_transport, _session, _control_socket, _gateway, _connector, _worker_link, _hosted_session]


@asynccontextmanager
async def _answering(status: int, location: str = "") -> Any:
    """A server that answers every request with *status*: where it is, and what it was asked."""
    asked: list[str] = []

    async def answer(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        asked.append((await reader.readuntil(b"\r\n\r\n")).decode().split("\r\n")[0])
        # A server's page of a redirect names its target too.
        body = f'{{"moved": "{location}"}}'.encode()
        head = f"HTTP/1.1 {status} {HTTPStatus(status).phrase}\r\nLocation: {location}\r\nConnection: close\r\n"
        writer.write(f"{head}Content-Length: {len(body)}\r\n\r\n".encode() + body)
        await writer.drain()
        writer.close()

    server = await asyncio.start_server(answer, "127.0.0.1", 0)
    try:
        yield f"127.0.0.1:{server.sockets[0].getsockname()[1]}", asked
    finally:
        server.close()


@pytest.mark.parametrize("status", [301, 302, 303, 307, 308])
@pytest.mark.parametrize("dial", SOCKETS)
async def test_no_socket_is_opened_anywhere_else(dial: Dial, status: int) -> None:
    async with asyncio.timeout(_TIMEOUT_S), _answering(200) as (other, asked_other):
        async with _answering(status, f"ws://{other}/elsewhere") as (named, asked_named):
            error = await dial(named)
    assert (len(asked_named), asked_other) == (1, [])
    assert f"WebSocket upgrade redirect refused: HTTP {status}" in error
    assert not re.search(rf"elsewhere|{other}", error)


@pytest.mark.parametrize("dial", SOCKETS)
async def test_another_refusal_is_told_as_it_was(dial: Dial) -> None:
    async def refuse(_connection: Any, _request: Any) -> Response:
        return Response(503, "Service Unavailable", Headers(), b"")

    async with asyncio.timeout(_TIMEOUT_S), serve(AsyncMock(), "127.0.0.1", 0, process_request=refuse) as server:
        error = await dial(f"127.0.0.1:{next(iter(server.sockets)).getsockname()[1]}")
    assert "HTTP 503" in error
    assert "redirect" not in error


@pytest.mark.parametrize("status", [301, 302, 303, 307, 308])
async def test_no_request_goes_anywhere_else(status: int) -> None:
    async with asyncio.timeout(_TIMEOUT_S), _answering(200) as (other, asked_other):
        async with _answering(status, f"http://{other}/elsewhere") as (named, asked_named):
            async with HijackClient(f"http://{named}", headers=_HEADERS) as client:
                answer = await client.acquire("w")
    assert (len(asked_named), asked_other) == (1, [])
    assert answer == (False, {"error": f"redirect refused: HTTP {status}"})
