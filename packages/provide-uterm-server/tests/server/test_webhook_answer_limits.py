#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""No endpoint the server asks something of can fill its memory with the answer."""

from __future__ import annotations

import asyncio
import contextlib
from typing import TYPE_CHECKING
from unittest.mock import AsyncMock

import pytest

from provide.uterm.server import _http
from provide.uterm.server.webhooks import WebhookConfig, WebhookManager
from tests.helpers.operator_webhooks import OPERATOR_WEBHOOKS

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

_CHUNK = b" " * (64 * 1024)
_ENDLESS = 64 << 20


class _Endless:
    """Answers with JSON and then blanks, for as long as anybody reads them."""

    def __init__(self) -> None:
        self.url = ""
        self.requests = 0
        self.sent = 0
        self.gone = asyncio.Event()

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        await reader.readuntil(b"\r\n\r\n")
        self.requests += 1
        with contextlib.suppress(ConnectionError):
            writer.write(f"HTTP/1.1 200 OK\r\nContent-Length: {_ENDLESS}\r\n\r\n{{}}".encode())
            while self.sent < _ENDLESS - 2:
                writer.write(_CHUNK)
                await writer.drain()
                self.sent += len(_CHUNK)
        writer.close()
        self.gone.set()


@pytest.fixture
async def endless(monkeypatch: pytest.MonkeyPatch) -> AsyncIterator[_Endless]:
    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    endless = _Endless()
    server = await asyncio.start_server(endless.serve, "127.0.0.1", 0)
    endless.url = f"http://hook.example:{server.sockets[0].getsockname()[1]}/hook"
    yield endless
    server.close()


@pytest.mark.parametrize("caller", OPERATOR_WEBHOOKS)
async def test_an_endless_answer_is_given_up(caller: str, endless: _Endless) -> None:
    await asyncio.wait_for(OPERATOR_WEBHOOKS[caller](endless.url, {}), timeout=10)
    await asyncio.wait_for(endless.gone.wait(), timeout=10)
    assert endless.requests == 1
    # The limit, and what the two sockets hold in between.
    assert endless.sent < _http.MAX_ANSWER_BYTES + (15 << 20)


async def test_a_session_webhook_has_its_event_when_it_says_so(endless: _Endless) -> None:
    """Only the status counts: the event is not sent again because of what follows."""
    manager = WebhookManager(resolver=lambda _host: ("127.0.0.1",), allow_loopback_destinations=True)
    config = WebhookConfig("wh1", "s1", endless.url, event_types=None, pattern=None, secret=None)
    await asyncio.wait_for(manager._deliver(config, {"type": "snapshot"}), timeout=10)
    await asyncio.wait_for(endless.gone.wait(), timeout=10)
    assert endless.requests == 1
    assert endless.sent < 16 << 20
