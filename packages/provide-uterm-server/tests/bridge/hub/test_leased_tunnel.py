#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A tunnel can be leased, for the lease says who alone may type; it has no agent to pause or to step."""

from __future__ import annotations

import json
import time
from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.protocol import CHANNEL_DATA, CHANNEL_HTTP, decode_frame

STEP = {"type": "control", "action": "step"}


class _Tunnel:
    """The server's end of a tunnel's connection, which takes no text."""

    def __init__(self) -> None:
        self.sent: list[Any] = []
        self.close = AsyncMock()

    async def send_bytes(self, data: bytes) -> None:
        self.sent.append(decode_frame(data))


async def _acquire(hub: TermHub) -> tuple[bool, str | None]:
    result: tuple[bool, str | None] = await hub.try_acquire_rest_hijack(
        "w1", owner="alice", lease_s=60, hijack_id="h1", now=time.monotonic()
    )
    return result


async def _leased(socket: Any, *, is_tunnel_worker: bool) -> TermHub:
    hub = TermHub()
    await hub.register_worker("w1", socket, is_tunnel_worker=is_tunnel_worker)
    assert await _acquire(hub) == (True, None)
    return hub


async def test_a_tunnel_is_leased_and_told_nothing() -> None:
    tunnel = _Tunnel()
    hub = await _leased(tunnel, is_tunnel_worker=True)
    state = hub.registry.require("w1")
    assert state.hijack_session is not None
    assert state.hijack_pending is None
    assert await _acquire(hub) == (False, "already_hijacked")

    assert await hub.send_owned_worker("w1", {"type": "input", "data": "x"}, rest_hijack_id="h1") == (True, None)
    (frame,) = tunnel.sent
    assert (frame.channel, frame.payload) == (CHANNEL_DATA, b"x")
    assert await hub.release_rest_hijack("w1", "h1") == (True, True)
    assert not hub.is_hijacked(state)


async def test_a_tunnel_cannot_be_stepped() -> None:
    tunnel = _Tunnel()
    hub = await _leased(tunnel, is_tunnel_worker=True)
    assert await hub.send_owned_worker("w1", STEP, rest_hijack_id="h1") == (False, "a tunnel cannot be stepped")
    assert await hub.send_owned_worker("w1", STEP, rest_hijack_id="h2") == (False, "invalid_owner")
    assert tunnel.sent == []


@pytest.mark.parametrize("message", [{"type": "http_action", "action": "step"}, {"type": "http_inspect_toggle"}])
async def test_what_is_no_step_goes_to_a_tunnel(message: dict[str, Any]) -> None:
    tunnel = _Tunnel()
    hub = await _leased(tunnel, is_tunnel_worker=True)
    assert await hub.send_owned_worker("w1", message, rest_hijack_id="h1") == (True, None)
    (frame,) = tunnel.sent
    assert (frame.channel, json.loads(frame.payload)) == (CHANNEL_HTTP, message)


async def test_other_control_frames_for_a_tunnel_are_no_failure() -> None:
    tunnel = _Tunnel()
    hub = await _leased(tunnel, is_tunnel_worker=True)
    pause = {"type": "control", "action": "pause"}
    assert await hub.send_owned_worker("w1", pause, rest_hijack_id="h1") == (True, None)
    assert tunnel.sent == []


async def test_a_worker_can_be_stepped() -> None:
    worker = AsyncMock()
    hub = await _leased(worker, is_tunnel_worker=False)
    assert await hub.send_owned_worker("w1", STEP, rest_hijack_id="h1") == (True, None)
    assert worker.send_text.await_count == 2
