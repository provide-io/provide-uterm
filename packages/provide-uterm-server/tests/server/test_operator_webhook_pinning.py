#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every operator-configured webhook dials the address that was checked, not a second DNS answer."""

from __future__ import annotations

import asyncio
import socket
import time
from typing import Any
from unittest.mock import AsyncMock, patch

import httpx2
import pytest

from provide.uterm.server import _http, webhooks
from provide.uterm.server._net import EgressRoute
from tests.helpers.operator_webhooks import OPERATOR_WEBHOOKS

_NAME = "rebind.example"


@pytest.mark.parametrize("caller", OPERATOR_WEBHOOKS)
async def test_the_checked_address_is_dialled(caller: str, monkeypatch: pytest.MonkeyPatch) -> None:
    """The guard is told 127.0.0.1; by the time of the dial the name is something else."""
    requests: list[bytes] = []

    async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        requests.append(await reader.readuntil(b"\r\n\r\n"))
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
        await writer.drain()
        writer.close()

    real_getaddrinfo = socket.getaddrinfo

    def rebound(host: Any, *args: Any, **kwargs: Any) -> Any:
        if host in (_NAME, _NAME.encode()):
            raise socket.gaierror("rebound")
        return real_getaddrinfo(host, *args, **kwargs)

    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    # A proxy resolves the name itself, so one from the environment is not used either.
    monkeypatch.setenv("http_proxy", "http://127.0.0.1:1")
    monkeypatch.setenv("no_proxy", "")
    server = await asyncio.start_server(serve, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    with patch("socket.getaddrinfo", rebound):
        await asyncio.wait_for(OPERATOR_WEBHOOKS[caller](f"http://{_NAME}:{port}/hook", {}), timeout=10)
    server.close()

    assert len(requests) == 1
    assert f"host: {_NAME}:{port}\r\n".encode() in requests[0].lower()


async def test_a_pooled_client_dials_nothing_it_was_not_told_about() -> None:
    async with _http.async_client(timeout=1.0, route=EgressRoute()) as client:
        with pytest.raises(httpx2.ConnectError, match="no address to dial"):
            await client.post("https://hook.example/")


async def test_delivery_gives_up_on_a_resolver_that_never_answers(monkeypatch: pytest.MonkeyPatch) -> None:
    async def hangs(_host: str) -> tuple[str, ...]:
        await asyncio.sleep(60)
        return ("93.184.216.34",)

    monkeypatch.setattr(webhooks, "_DELIVERY_DNS_TIMEOUT_S", 0.01)
    answer = webhooks._delivery_addresses("https://slow.example/", hangs, allow_loopback_destinations=False)
    assert await asyncio.wait_for(answer, timeout=5) == ()


async def test_registration_gives_up_on_a_resolver_that_never_answers(monkeypatch: pytest.MonkeyPatch) -> None:
    release = asyncio.Event()
    loop = asyncio.get_running_loop()
    stopped = {"value": False}

    def hangs(*_args: Any, **_kwargs: Any) -> Any:
        deadline = time.monotonic() + 3
        while not stopped["value"] and time.monotonic() < deadline:
            time.sleep(0.01)
        return []

    monkeypatch.setattr(webhooks, "_REGISTER_DNS_TIMEOUT_S", 0.05)
    monkeypatch.setattr("socket.getaddrinfo", hangs)
    # The server keeps serving while it waits.
    loop.call_later(0.01, release.set)
    registration = asyncio.create_task(webhooks.WebhookManager().register("s1", "https://slow.example/"))
    await asyncio.wait_for(release.wait(), timeout=5)
    assert not registration.done()
    try:
        with pytest.raises(ValueError, match="could not be resolved"):
            await asyncio.wait_for(registration, timeout=5)
    finally:
        stopped["value"] = True
