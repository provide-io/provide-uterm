#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A server that shuts down waits for its connections, and for none of them longer than the limit."""

from __future__ import annotations

import asyncio
import socket
from contextlib import suppress
from typing import Any
from unittest import mock

import pytest
import uvicorn
import websockets
from fastapi import FastAPI

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server import cli
from provide.uterm.server.bridge.hub import TermHub

pytestmark = pytest.mark.timeout(30)

_WORKER_TOKEN = "worker-token-of-the-shutdown-tests"  # pragma: allowlist secret


def _served(app: FastAPI) -> dict[str, Any]:
    """What ``uterm server`` gives uvicorn besides the app."""
    with mock.patch("uvicorn.run") as run, mock.patch.object(cli, "create_server_app", return_value=app):
        cli.main([])
    ((served,), options) = run.call_args
    assert served is app
    return dict(options)


def test_the_limit() -> None:
    assert TerminalDefaults.SHUTDOWN_LIMIT_S == 10
    assert _served(FastAPI())["timeout_graceful_shutdown"] == TerminalDefaults.SHUTDOWN_LIMIT_S


async def test_a_browser_that_does_not_read_holds_up_no_shutdown(monkeypatch: pytest.MonkeyPatch) -> None:
    limit = 1
    monkeypatch.setattr(TerminalDefaults, "SHUTDOWN_LIMIT_S", limit)
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "admin", worker_token=_WORKER_TOKEN)
    app = FastAPI()
    app.include_router(hub.create_router())
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        server = uvicorn.Server(uvicorn.Config(app, **{**_served(app), "log_level": "critical"}))
        serving = asyncio.create_task(server.serve(sockets=[listener]))
        while not server.started:
            await asyncio.sleep(0.01)
        at = f"ws://127.0.0.1:{listener.getsockname()[1]}/ws"
        as_worker = {"Authorization": f"Bearer {_WORKER_TOKEN}"}
        worker = await websockets.connect(f"{at}/worker/w1/term", additional_headers=as_worker)
        sleeper = await websockets.connect(f"{at}/browser/w1/term", max_queue=1, compression=None)
        try:
            # Until not even the buffers of the connection take any more.
            while not any(outbox._waiting.frames for pace in hub.browser_paces.values() for outbox in pace.outboxes):
                await worker.send("x" * 60_000)
                await asyncio.sleep(0)
            began = asyncio.get_running_loop().time()
            server.should_exit = True
            await asyncio.wait({serving}, timeout=limit + 5)
            assert serving.done()
            assert asyncio.get_running_loop().time() - began >= limit
        finally:
            for connection in (worker, sleeper):
                connection.transport.abort()
            with suppress(TimeoutError):
                await asyncio.wait_for(serving, 10)
