#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""E2E worker token authentication tests."""

from __future__ import annotations

import asyncio
import json
from contextlib import asynccontextmanager

import pytest
import uvicorn
from fastapi import FastAPI
from websockets.exceptions import InvalidStatus

from provide.uterm.client import connect_async_ws
from provide.uterm.server.bridge.hub import TermHub

from .conftest import _wait_for_server, _ws_url


@asynccontextmanager
async def _hub_with_worker_token(token: str | None = None):
    """Context manager: hub with optional worker token."""
    hub = TermHub(
        resolve_browser_role=lambda _ws, _worker_id: "admin",
        worker_token=token,
        allow_workers_without_token=True,
    )
    app = FastAPI()
    app.include_router(hub.create_router())

    config = uvicorn.Config(app, host="127.0.0.1", port=0, log_level="critical")
    server = uvicorn.Server(config)
    task = asyncio.create_task(server.serve())

    try:
        await _wait_for_server(server, task, "auth_hub")
        port: int = server.servers[0].sockets[0].getsockname()[1]
        yield hub, f"http://127.0.0.1:{port}"
    finally:
        server.should_exit = True
        await asyncio.wait_for(task, timeout=5.0)


async def _refused(base_url: str, worker_id: str, headers: dict[str, str] | None = None) -> None:
    """The answer to the handshake says it; there is no socket to close."""
    with pytest.raises(InvalidStatus) as refused:
        async with connect_async_ws(_ws_url(base_url, f"/ws/worker/{worker_id}/term"), additional_headers=headers):
            pass
    assert refused.value.response.status_code == 401


class TestWorkerTokenAuth:
    """Worker token authentication on WS /ws/worker/{id}/term endpoint."""

    async def test_worker_without_token_is_refused(self) -> None:
        """Worker connects without Authorization header."""
        async with _hub_with_worker_token(token="secret-token") as (_hub, base_url):
            await _refused(base_url, "wa1")

    async def test_worker_wrong_token_is_refused(self) -> None:
        async with _hub_with_worker_token(token="secret-token") as (_hub, base_url):
            await _refused(base_url, "wa2", {"Authorization": "Bearer wrong-token"})

    async def test_worker_correct_token_connects(self) -> None:
        """Worker connects with correct token; connection accepted and receives hello."""
        async with _hub_with_worker_token(token="secret-token") as (_hub, base_url):
            url = _ws_url(base_url, "/ws/worker/wa3/term")
            async with connect_async_ws(url, additional_headers={"Authorization": "Bearer secret-token"}) as ws:
                # Should receive snapshot_req message from hub
                msg_str = await asyncio.wait_for(ws.recv(), timeout=1.0)
                msg = json.loads(msg_str)
                # First message should be snapshot_req
                assert msg.get("type") == "snapshot_req", f"Expected snapshot_req, got {msg.get('type')}"

    async def test_no_token_required_when_not_set(self) -> None:
        """Hub without worker_token; worker connects without auth header successfully."""
        async with _hub_with_worker_token(token=None) as (_hub, base_url):
            url = _ws_url(base_url, "/ws/worker/wa4/term")
            async with connect_async_ws(url) as ws:
                # Should connect and receive snapshot_req
                msg_str = await asyncio.wait_for(ws.recv(), timeout=1.0)
                msg = json.loads(msg_str)
                assert msg.get("type") == "snapshot_req", f"Expected snapshot_req without auth, got {msg.get('type')}"

    async def test_partial_bearer_prefix_fails(self) -> None:
        """Authorization header with 'Bearer' but no token fails auth."""
        async with _hub_with_worker_token(token="secret-token") as (_hub, base_url):
            await _refused(base_url, "wa5", {"Authorization": "Bearer"})
