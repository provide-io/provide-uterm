#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a viewer types reaches the agent at the far end of a tunnel: the real hub, sockets and agents."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import Any
from unittest.mock import AsyncMock

import uvicorn
from fastapi import FastAPI

from provide.uterm.cli.share import _run_share
from provide.uterm.client import connect_async_ws
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.models import WorkerTermState
from provide.uterm.server.pam_tunnel import PamTunnelBridge
from provide.uterm.tunnel.client import TunnelClient
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.protocol import CHANNEL_DATA, TunnelFrame
from tests.helpers.control_channel import decode_chunk

TYPED = ["ls -la\r", "x", "é☃", "\x02\x00GET / HTTP/1.1\r\n", "\x01\x01"]


@asynccontextmanager
async def _tunnel() -> AsyncIterator[tuple[TermHub, str]]:
    """A hub that listens, and its address without a scheme."""
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    server = uvicorn.Server(uvicorn.Config(app, host="127.0.0.1", port=0, log_level="critical"))
    serving = asyncio.create_task(server.serve())
    try:
        while not server.started:
            await asyncio.sleep(0.01)
        yield hub, f"ws://127.0.0.1:{server.servers[0].sockets[0].getsockname()[1]}"
    finally:
        server.should_exit = True
        await asyncio.wait_for(serving, timeout=10)


@asynccontextmanager
async def _viewer(hub: TermHub, address: str) -> AsyncIterator[Any]:
    """A browser that may type, once the agent is there."""
    while (state := hub.registry.get("w1")) is None or state.worker_ws is None:
        await asyncio.sleep(0.01)
    await hub.set_worker_hello_mode("w1", "open")
    async with connect_async_ws(f"{address}/ws/browser/w1/term") as browser:
        yield browser


class _Terminal:
    """The terminal of ``uterm share``: silent, and it keeps what is typed."""

    def __init__(self) -> None:
        self.got = b""
        self.changed = asyncio.Event()

    async def read(self, _size: int) -> bytes:
        await asyncio.Event().wait()
        return b""

    async def write(self, data: bytes) -> None:
        self.got += data
        self.changed.set()


async def _type(browser: Any) -> bytes:
    for text in TYPED:
        await browser.send_json({"type": "input", "data": text})
    return "".join(TYPED).encode()


async def test_a_shared_terminal_gets_what_was_typed_and_nothing_else() -> None:
    terminal = _Terminal()
    async with asyncio.timeout(20), _tunnel() as (hub, address):
        agent = asyncio.create_task(_run_share(terminal, f"{address}/tunnel/w1", ""))
        async with _viewer(hub, address) as browser:
            # For an agent that inspects HTTP; a terminal has nothing to toggle.
            await browser.send_json({"type": "http_intercept_toggle", "enabled": True})
            typed = await _type(browser)
            while len(terminal.got) < len(typed):
                terminal.changed.clear()
                await terminal.changed.wait()
        agent.cancel()
        await asyncio.gather(agent, return_exceptions=True)
    assert terminal.got == typed


async def test_a_relayed_login_gets_what_was_typed() -> None:
    here = TermHub()
    session = AsyncMock()
    here.registry._workers["login"] = WorkerTermState(worker_ws=session)
    got = ""
    async with asyncio.timeout(20), _tunnel() as (hub, address):
        relay = PamTunnelBridge(f"{address}/tunnel/w1", "", here, "login", writable=True)
        await relay.start()
        async with _viewer(hub, address) as browser:
            typed = await _type(browser)
            while len(got.encode()) < len(typed):
                await asyncio.sleep(0.01)
                sent = [call.args[0] for call in session.send_text.await_args_list]
                frames = [frame for text in sent for frame in decode_chunk(text, data_type="input")]
                got = "".join(frame["data"] for frame in frames if frame["type"] == "input")
        await relay.stop()
    assert got.encode() == typed


async def test_nobody_types_a_frame_for_another_channel() -> None:
    """``uterm tunnel`` writes what comes on the TCP channel to the service it exposes."""
    async with asyncio.timeout(20), _tunnel() as (hub, address):
        agent = TunnelClient(f"{address}/tunnel/w1", "")
        await agent.connect()
        async with _viewer(hub, address) as browser:
            await _type(browser)
            frames = [await agent.recv() for _ in TYPED]
        await agent.close()
    assert frames == [TunnelFrame(CHANNEL_DATA, 0, text.encode()) for text in TYPED]
