#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a local program shows reaches whoever looks: the real connector, session and hub."""

from __future__ import annotations

import asyncio
from typing import Any

import uvicorn
from fastapi import FastAPI
from provide.uterm.client import connect_async_ws
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.runtime import HostedSessionRuntime

import provide.uterm.pty.connector  # noqa: F401  # registers the type

_SID = "local"


async def _snapshot(browser: Any) -> dict[str, Any]:
    while True:
        frame = await browser.receive_json()
        if frame.get("type") == "snapshot" and frame["screen"]:
            return frame


async def test_a_snapshot_of_a_local_program_reaches_its_viewer() -> None:
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router())
    server = uvicorn.Server(uvicorn.Config(app, host="127.0.0.1", port=0, log_level="critical"))
    serving = asyncio.create_task(server.serve())
    while not server.started:
        await asyncio.sleep(0.01)
    address = f"127.0.0.1:{server.servers[0].sockets[0].getsockname()[1]}"
    program = {"command": "/bin/sh", "args": ["-c", "echo here I am; exec sleep 60"]}
    session = HostedSessionRuntime(
        SessionDefinition(session_id=_SID, display_name=_SID, connector_type="pty", connector_config=program),
        public_base_url=f"http://{address}",
        recording=RecordingConfig(enabled_by_default=False),
    )
    try:
        async with asyncio.timeout(10):
            async with connect_async_ws(f"ws://{address}/ws/browser/{_SID}/term") as browser:
                await session.start()
                shown = await _snapshot(browser)
        assert (shown["screen"].strip(), shown["prompt_detected"]) == ("here I am", None)
    finally:
        await session.stop()
        server.should_exit = True
        await asyncio.wait_for(serving, timeout=10)
