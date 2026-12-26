#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The relay is told of every login, and asked for a tunnel only for one that got a session."""

from __future__ import annotations

import asyncio
import tempfile
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest

from provide.uterm.server import pam_integration
from provide.uterm.server.models import PamConfig, ServerConfig
from provide.uterm.server.pam_integration import OpenLogins, _on_open, run_pam_integration

pam_listener = pytest.importorskip("provide.uterm.pty.pam_listener", reason="provide-uterm-platform not installed")

ALLOWED = "/run/uterm-cap/uterm-cap-42.sock"
RELAY: dict[str, Any] = {
    "notify_socket": "/run/uterm.sock",
    "relay_url": "https://relay.example.com",
    "relay_token": "tok",
}
CAPTURE: dict[str, Any] = {"mode": "capture", "auto_session": False}


async def _told_and_asked(
    monkeypatch: pytest.MonkeyPatch, settings: dict[str, Any], socket: str | None, *, fails: bool = False
) -> tuple[int, int]:
    """How often the relay is told of a login, and how often it is asked for a tunnel."""
    told, asked = AsyncMock(), AsyncMock(return_value=None)
    monkeypatch.setattr(pam_integration, "_forward_to_relay", told)
    monkeypatch.setattr(pam_integration, "_create_relay_tunnel", asked)
    monkeypatch.setattr(pam_integration, "capture_socket_allowed", lambda path, _config: path == ALLOWED)
    registry = MagicMock()
    registry.create_session = AsyncMock(side_effect=ValueError("session limit reached") if fails else None)
    mode = "capture" if socket else "notify"
    login = pam_listener.PamEvent(
        event="open", username="ada", tty="/dev/pts/4", pid=42, mode=mode, capture_socket=socket
    )
    await _on_open(login, PamConfig(**RELAY, **settings), registry, {})
    return told.await_count, asked.await_count


@pytest.mark.parametrize(("settings", "socket"), [({"auto_session": True}, None), (CAPTURE, ALLOWED)])
async def test_a_login_with_a_session_gets_a_tunnel(
    monkeypatch: pytest.MonkeyPatch, settings: dict[str, Any], socket: str | None
) -> None:
    assert await _told_and_asked(monkeypatch, settings, socket) == (1, 1)


@pytest.mark.parametrize(
    ("settings", "socket", "fails"),
    [
        pytest.param({"auto_session": False}, None, False, id="none is made for a login"),
        pytest.param({"auto_session": True}, None, True, id="none could be made"),
        pytest.param(CAPTURE, ALLOWED, True, id="none could be made of what is captured"),
        pytest.param(CAPTURE, "/tmp/somebody.sock", False, id="its socket is refused"),
        pytest.param(CAPTURE, None, False, id="nothing is captured"),
    ],
)
async def test_a_login_without_one_is_only_told(
    monkeypatch: pytest.MonkeyPatch, settings: dict[str, Any], socket: str | None, fails: bool
) -> None:
    assert await _told_and_asked(monkeypatch, settings, socket, fails=fails) == (1, 0)


async def test_a_login_that_ended_while_the_tunnel_was_made_is_not_shown(monkeypatch: pytest.MonkeyPatch) -> None:
    logins = OpenLogins()
    bridge = MagicMock(start=AsyncMock(side_effect=logins.clear), stop=AsyncMock())
    monkeypatch.setattr(pam_integration, "_forward_to_relay", AsyncMock())
    monkeypatch.setattr(pam_integration, "_create_relay_tunnel", AsyncMock(return_value=("t", "wss://x")))
    monkeypatch.setattr("provide.uterm.server.pam_tunnel.PamTunnelBridge", MagicMock(return_value=bridge))
    login = pam_listener.PamEvent(event="open", username="ada", tty="/dev/pts/4", pid=42, mode="notify")
    registry = MagicMock(create_session=AsyncMock())
    await _on_open(login, PamConfig(**RELAY, auto_session=True), registry, logins.bridges, logins)
    bridge.stop.assert_awaited_once_with()
    assert logins.bridges == {}


async def test_the_server_takes_every_bridge_down_with_it() -> None:
    logins = OpenLogins()
    bridges = [MagicMock(stop=AsyncMock(side_effect=OSError("gone"))), MagicMock(stop=AsyncMock())]
    logins.bridges.update(zip("ab", bridges, strict=True))
    # Under /tmp, not tmp_path: a socket path has about 100 bytes on macOS.
    with tempfile.TemporaryDirectory(dir="/tmp") as directory:
        notify = Path(directory, "n.sock")
        config = ServerConfig(pam=PamConfig(notify_socket=str(notify)))
        running = asyncio.create_task(run_pam_integration(config, MagicMock(), logins=logins))
        async with asyncio.timeout(10):
            while not notify.exists():
                await asyncio.sleep(0.01)
            running.cancel()
            await running
    for bridge in bridges:
        bridge.stop.assert_awaited_once_with()
    assert logins.bridges == {}
