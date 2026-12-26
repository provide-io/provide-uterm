#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A login is seen on the relay as it is here: real terminals, sessions, hubs and sockets on both sides."""

from __future__ import annotations

import asyncio
import getpass
import struct
import tempfile
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

pam_listener = pytest.importorskip("provide.uterm.pty.pam_listener", reason="provide-uterm-platform not installed")
capture = pytest.importorskip("provide.uterm.pty.capture")

import uvicorn
from fastapi import FastAPI

from provide.uterm.client import connect_async_ws
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.config_schema import PamConfig, RecordingConfig
from provide.uterm.server.pam_integration import OpenLogins, _on_close, _on_open
from provide.uterm.server.registry import SessionRegistry
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes

USER = getpass.getuser()
THERE = "over-there"


@asynccontextmanager
async def _listening(app: FastAPI) -> AsyncIterator[str]:
    server = uvicorn.Server(uvicorn.Config(app, host="127.0.0.1", port=0, log_level="critical"))
    serving = asyncio.create_task(server.serve())
    try:
        while not server.started:
            await asyncio.sleep(0.01)
        yield f"127.0.0.1:{server.servers[0].sockets[0].getsockname()[1]}"
    finally:
        server.should_exit = True
        await asyncio.wait_for(serving, timeout=10)


@asynccontextmanager
async def _relay() -> AsyncIterator[SimpleNamespace]:
    """Another server: it is told of logins, and makes a tunnel when asked for one."""
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    relay = SimpleNamespace(hub=hub, told=[], asked=[], address="")

    @app.post("/api/pam-events")
    async def told(event: dict[str, Any]) -> dict[str, Any]:
        relay.told.append(event)
        return {}

    @app.post("/api/tunnels")
    async def asked(wanted: dict[str, Any]) -> dict[str, Any]:
        relay.asked.append(wanted)
        return {"worker_token": "t0ken", "ws_endpoint": f"ws://{relay.address}/tunnel/{THERE}"}

    async with _listening(app) as relay.address:
        yield relay


@asynccontextmanager
async def _here(tmp_path: Path) -> AsyncIterator[SessionRegistry]:
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router())
    async with _listening(app) as address:
        registry = SessionRegistry(
            [],
            hub=hub,
            public_base_url=f"http://{address}",
            recording=RecordingConfig(directory=tmp_path, enabled_by_default=False),
        )
        try:
            yield registry
        finally:
            for session in list(registry._runtimes):
                await registry.delete_session(session)


class _Viewer:
    """Somebody who looks at the login on the relay."""

    def __init__(self, browser: Any) -> None:
        self.browser = browser
        self.shown = ""

    async def sees(self, text: str) -> None:
        while text not in self.shown:
            frame = await self.browser.receive_json()
            self.shown += frame.get("data", "") if frame.get("type") == "term" else ""


@asynccontextmanager
async def _viewing(relay: SimpleNamespace) -> AsyncIterator[_Viewer]:
    while (tunnel := relay.hub.registry.get(THERE)) is None or tunnel.worker_ws is None:
        await asyncio.sleep(0.01)
    await relay.hub.set_worker_hello_mode(THERE, "open")
    async with connect_async_ws(f"ws://{relay.address}/ws/browser/{THERE}/term") as browser:
        yield _Viewer(browser)


def _event(kind: str, **more: Any) -> Any:
    return pam_listener.PamEvent(event=kind, username=USER, tty="/dev/pts/7", pid=1, **{"mode": "notify", **more})


async def _writes(path: str, text: str) -> asyncio.StreamWriter:
    """What the shim in the login's shell sends."""
    while not Path(path).exists():
        await asyncio.sleep(0.01)
    _reader, writer = await asyncio.open_unix_connection(path)
    await _prints(writer, text)
    return writer


async def _prints(writer: asyncio.StreamWriter, text: str) -> None:
    data = text.encode()
    writer.write(struct.pack("!BI", capture.CHANNEL_STDOUT, len(data)) + data)
    await writer.drain()


async def test_the_shell_of_a_login_is_seen_and_typed_in_on_the_relay(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Its prompt was there before the tunnel, and the session here loses none of it."""
    # Only root may start a program as somebody, be it as itself.
    monkeypatch.setattr("provide.uterm.pty.connector.UidMap.resolve", lambda *_args, **_kwargs: None)
    shell = tmp_path / "shell"
    shell.write_text('#!/bin/sh\necho welcome\nwhile read -r typed; do echo "you typed <$typed>"; done\n')
    shell.chmod(0o755)
    logins = OpenLogins()
    async with asyncio.timeout(30), _relay() as relay, _here(tmp_path) as registry:
        config = PamConfig(
            relay_url=f"http://{relay.address}", relay_token="tok", auto_session=True, auto_session_command=str(shell)
        )
        await _on_open(_event("open"), config, registry, logins.bridges, logins)
        [session] = registry._runtimes
        async with _viewing(relay) as viewer:
            await viewer.browser.send_json({"type": "input", "data": "héllo\n"})
            await viewer.sees("you typed <héllo>")
            assert "welcome" in viewer.shown
        async with connect_async_ws(
            f"{registry._public_base_url.replace('http', 'ws')}/ws/browser/{session}/term"
        ) as own:
            while (frame := await own.receive_json()).get("type") != "snapshot":
                pass
        assert "welcome" in frame["screen"]
        assert "you typed <héllo>" in frame["screen"]
        await _on_close(_event("close"), config, registry, logins.bridges, logins)
        while (tunnel := relay.hub.registry.get(THERE)) is not None and tunnel.worker_ws is not None:
            await asyncio.sleep(0.01)
    assert [wanted["session_id"] for wanted in relay.asked] == [session]
    assert [event["event"] for event in relay.told] == ["open", "close"]
    assert logins.bridges == {}


async def test_a_captured_login_is_only_seen(tmp_path: Path) -> None:
    logins = OpenLogins()
    # Under /tmp, not tmp_path: a socket path has about 100 bytes on macOS.
    with tempfile.TemporaryDirectory(dir="/tmp") as sockets:
        path = str(Path(sockets).resolve() / "c.sock")
        async with asyncio.timeout(30), _relay() as relay, _here(tmp_path) as registry:
            config = PamConfig(
                relay_url=f"http://{relay.address}",
                relay_token="tok",
                mode="capture",
                capture_socket_dir=str(Path(path).parent),
            )
            await _on_open(
                _event("open", mode="capture", capture_socket=path), config, registry, logins.bridges, logins
            )
            async with _viewing(relay) as viewer:
                shim = await _writes(path, "first line\n")
                await viewer.sees("first line")
                await viewer.browser.send_json({"type": "input", "data": "nobody gets this\n"})
                await _prints(shim, "second line\n")
                await viewer.sees("second line")
            assert viewer.shown.count("first line") == 1
            shim.close()
            await _on_close(
                _event("close", mode="capture", capture_socket=path), config, registry, logins.bridges, logins
            )
