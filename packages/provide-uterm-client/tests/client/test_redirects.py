#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A redirect is refused by name of its status, and nobody is told where it leads."""

from __future__ import annotations

import asyncio
from typing import Any

import httpx2
import pytest
from websockets.asyncio.server import serve
from websockets.datastructures import Headers
from websockets.exceptions import InvalidStatus, SecurityError
from websockets.http11 import Response
from websockets.sync.client import connect

from provide.uterm.client.hijack import HijackClient
from provide.uterm.transports.ws_dial import NoRedirectSyncConnection

_ELSEWHERE = "elsewhere.example"


@pytest.mark.parametrize("status", [300, 307, 399])
async def test_a_request_goes_nowhere_else(status: int) -> None:
    asked: list[str] = []

    def answer(request: httpx2.Request) -> httpx2.Response:
        asked.append(request.url.host)
        return httpx2.Response(status, headers={"location": f"https://{_ELSEWHERE}/"}, text=_ELSEWHERE)

    async with HijackClient("http://hub.example", transport=httpx2.MockTransport(answer)) as client:
        assert await client._request("GET", "/x") == (False, {"error": f"redirect refused: HTTP {status}"})
    assert asked == ["hub.example"]


@pytest.mark.parametrize(
    ("status", "error", "said"),
    [
        (302, SecurityError, "WebSocket upgrade redirect refused: HTTP 302"),
        (403, InvalidStatus, "server rejected WebSocket connection: HTTP 403"),
    ],
)
async def test_a_socket_in_a_thread_is_opened_nowhere_else(status: int, error: type[Exception], said: str) -> None:
    def refuse(_connection: Any, _request: Any) -> Response:
        return Response(status, "", Headers({"Location": f"ws://{_ELSEWHERE}/", "Content-Length": "0"}))

    async with serve(lambda _socket: asyncio.sleep(0), "127.0.0.1", 0, process_request=refuse) as server:
        port = next(iter(server.sockets)).getsockname()[1]
        with pytest.raises(error) as refused:
            await asyncio.to_thread(connect, f"ws://127.0.0.1:{port}/", create_connection=NoRedirectSyncConnection)
    assert str(refused.value) == said
