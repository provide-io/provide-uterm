#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A webhook goes to the addresses that were checked, whatever DNS says a moment later."""

from __future__ import annotations

import asyncio
import socket
from typing import Any
from unittest.mock import patch

import httpx2
import pytest

from provide.uterm.server import _http
from provide.uterm.server._net import EgressRoute
from provide.uterm.server.egress import EgressBlockedError, assert_webhook_target_allowed
from provide.uterm.server.webhooks import WebhookConfig, WebhookManager

_NAME = "rebind.example"


class _Receiver:
    """A loopback HTTP server on a free port that keeps the requests it got."""

    async def __aenter__(self) -> _Receiver:
        self.requests: list[bytes] = []
        self._server = await asyncio.start_server(self._serve, "127.0.0.1", 0)
        self.port: int = self._server.sockets[0].getsockname()[1]
        return self

    async def __aexit__(self, *_exc: object) -> None:
        self._server.close()
        await self._server.wait_closed()

    async def _serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.requests.append(await reader.readuntil(b"\r\n\r\n"))
        writer.write(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
        await writer.drain()
        writer.close()


async def test_a_second_dns_answer_is_never_asked_for() -> None:
    """The name is checked as 127.0.0.1; by the time of the dial it names something else."""
    looked_up: list[Any] = []
    real_getaddrinfo = socket.getaddrinfo

    def rebound(host: Any, *args: Any, **kwargs: Any) -> Any:
        looked_up.append(host.decode() if isinstance(host, bytes) else host)
        if looked_up[-1] == _NAME:
            raise socket.gaierror("rebound")
        return real_getaddrinfo(host, *args, **kwargs)

    async with _Receiver() as receiver:
        manager = WebhookManager(resolver=lambda _host: ("127.0.0.1",), allow_loopback_destinations=True)
        cfg = WebhookConfig("wh1", "s1", f"http://{_NAME}:{receiver.port}/hook", None, None, None)
        with patch("socket.getaddrinfo", rebound), patch("provide.uterm.server.webhooks._RETRY_DELAYS", ()):
            await asyncio.wait_for(manager._deliver(cfg, {"type": "snapshot"}), timeout=10)

    assert _NAME not in looked_up
    [request] = receiver.requests
    assert request.startswith(b"POST /hook HTTP/1.1\r\n")
    # The receiver still hears the name it was registered under.
    assert f"host: {_NAME}:{receiver.port}\r\n".encode() in request.lower()


class _Dials:
    """Stands in for the network below the pinned transport."""

    def __init__(self, unreachable: set[str]) -> None:
        self.unreachable = unreachable
        self.seen: list[tuple[str, str, str]] = []

    async def __call__(self, _transport: Any, request: httpx2.Request) -> httpx2.Response:
        self.seen.append((str(request.url), request.headers["host"], request.extensions["sni_hostname"]))
        if request.url.host in self.unreachable:
            raise httpx2.ConnectError("unreachable")
        return httpx2.Response(200)


async def _post(url: str, addresses: tuple[str, ...], dials: _Dials) -> httpx2.Response:
    with patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", lambda *args: dials(*args)):
        async with _http.async_client(timeout=1.0, route=EgressRoute(addresses)) as client:
            return await client.post(url, content=b"{}")


async def test_the_certificate_is_still_checked_against_the_name() -> None:
    dials = _Dials(set())
    await _post("https://hook.example:8443/a?b=c", ("93.184.216.34",), dials)
    assert dials.seen == [("https://93.184.216.34:8443/a?b=c", "hook.example:8443", "hook.example")]


async def test_the_next_checked_address_is_tried_when_one_is_unreachable() -> None:
    dials = _Dials({"2606:2800:220:1::1"})
    response = await _post("https://hook.example/", ("2606:2800:220:1::1", "93.184.216.34"), dials)
    assert response.status_code == 200
    assert [url for url, *_ in dials.seen] == ["https://[2606:2800:220:1::1]/", "https://93.184.216.34/"]


async def test_no_other_address_is_tried_when_none_is_reachable() -> None:
    dials = _Dials({"93.184.216.34", "93.184.216.35"})
    with pytest.raises(httpx2.ConnectError):
        await _post("https://hook.example/", ("93.184.216.34", "93.184.216.35"), dials)
    assert len(dials.seen) == 2


@pytest.mark.parametrize("url", ["", "not-a-url", "file:///etc/passwd", "https:///decide"])
async def test_a_webhook_target_without_a_host_is_refused(url: str) -> None:
    with pytest.raises(EgressBlockedError, match="has no host"):
        await assert_webhook_target_allowed(url)
