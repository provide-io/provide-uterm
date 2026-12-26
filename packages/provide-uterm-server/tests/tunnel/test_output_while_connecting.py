#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a tunnel's agent prints while a browser is being greeted reaches that browser.

An agent sends no screen, so nothing makes up for output that is not passed on.
"""

from __future__ import annotations

import asyncio
from typing import Any

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.protocol import CHANNEL_DATA, encode_frame


@pytest.mark.timeout(20)
def test_output_that_comes_after_the_hello_is_shown(monkeypatch: pytest.MonkeyPatch) -> None:
    hub = TermHub(allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    printed = asyncio.Event()
    activate = hub.activate_browser_broadcasts
    broadcast = hub.broadcast

    async def activate_later(*args: Any) -> None:
        await printed.wait()
        await activate(*args)

    async def noticed(worker_id: str, frame: dict[str, Any], **more: Any) -> None:
        await broadcast(worker_id, frame, **more)
        if frame["type"] == "term":
            printed.set()

    monkeypatch.setattr(hub, "activate_browser_broadcasts", activate_later)
    monkeypatch.setattr(hub, "broadcast", noticed)
    with (
        TestClient(app) as client,
        client.websocket_connect("/tunnel/t1") as agent,
        client.websocket_connect("/ws/browser/t1/term") as browser,
    ):
        while '"hello"' not in browser.receive_text():
            pass
        agent.send_bytes(encode_frame(CHANNEL_DATA, b"while it connects"))
        while "while it connects" not in browser.receive_text():
            pass
