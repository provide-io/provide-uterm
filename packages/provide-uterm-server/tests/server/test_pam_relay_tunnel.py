#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The relay is told of every login, and asked for a tunnel only for one that got a session."""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest

from provide.uterm.server import pam_integration
from provide.uterm.server.models import PamConfig
from provide.uterm.server.pam_integration import _on_open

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
