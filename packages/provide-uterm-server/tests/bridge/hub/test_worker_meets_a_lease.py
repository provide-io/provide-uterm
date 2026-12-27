#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A worker or a tunnel that connects while somebody has the lease of its session."""

from __future__ import annotations

import asyncio
import time
from typing import Any
from unittest.mock import AsyncMock, patch

import pytest

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder
from provide.uterm.server.bridge.hub import TermHub, connection, lease
from provide.uterm.server.bridge.models import HijackSession, WorkerTermState
from provide.uterm.server.bridge.routes import browser_handlers

LEASE_S = 60


class _Socket:
    """The server's end of a worker's connection, or of a tunnel's."""

    def __init__(self, hub: Any) -> None:
        self.hub = hub
        self.sent: list[Any] = []
        self.stood_when_told: list[bool] = []
        self.close = AsyncMock()

    async def send_text(self, text: str) -> None:
        if self.hub is not None:
            self.stood_when_told.append(await self.hub.is_active_worker("w1", self))
        (event,) = ControlFrameDecoder().feed(text)
        assert isinstance(event, ControlChunk)
        self.sent.append(event.control)


def _socket(hub: TermHub | None = None) -> Any:
    return _Socket(hub)


def _hub(*, rest_s: float | None = None, dashboard_s: float | None = None) -> tuple[TermHub, Any]:
    """A hub with a session that has had a worker, and the leases of it that end in so many seconds."""
    hub, now = TermHub(), time.monotonic()
    state = WorkerTermState(worker_ws=_socket())
    if rest_s is not None:
        state.hijack_session = HijackSession(hijack_id="h1", owner="alice", lease_expires_at=now + rest_s)
    if dashboard_s is not None:
        state.hijack_owner = _socket()
        state.hijack_owner_expires_at = now + dashboard_s
    hub.registry.put("w1", state)
    return hub, state


async def _connects(hub: TermHub, socket: Any, **how: Any) -> bool:
    ended: bool = await hub.register_worker("w1", socket, **how)
    await asyncio.gather(*hub._background_tasks)
    return ended


@pytest.mark.parametrize(
    ("leases", "told"),
    [
        ({"rest_s": LEASE_S}, {"owner": "alice", "hijack_id": "h1"}),
        ({"dashboard_s": LEASE_S}, {"owner": "dashboard", "lease_s": 0}),
        # What has expired is nobody's any more.
        ({"rest_s": LEASE_S, "dashboard_s": -1}, {"owner": "alice", "hijack_id": "h1"}),
        ({"rest_s": -1, "dashboard_s": LEASE_S}, {"owner": "dashboard", "lease_s": 0}),
    ],
)
async def test_a_worker_is_told_to_pause_before_it_stands(leases: dict[str, float], told: dict[str, Any]) -> None:
    hub, state = _hub(**leases)
    owner, generation, newcomer = state.hijack_owner, state.ownership_generation, _socket(hub)

    with patch("provide.uterm.server.bridge.hub.lease.time.time", return_value=1234.5):
        assert await _connects(hub, newcomer) is False

    assert newcomer.sent == [{"type": "control", "action": "pause", "ts": 1234.5} | told]
    # Whoever may type is served by the worker that stands: this one was not yet.
    assert newcomer.stood_when_told == [False]
    assert state.worker_ws is newcomer
    assert state.ownership_generation > generation
    # The lease lives on, but for the part of it that has expired.
    assert (state.hijack_session is not None) == (leases.get("rest_s", -1) > 0)
    assert state.hijack_owner is (owner if leases.get("dashboard_s", -1) > 0 else None)
    assert (state.hijack_owner_expires_at is not None) == (leases.get("dashboard_s", -1) > 0)


@pytest.mark.parametrize("leases", [{}, {"rest_s": -1}, {"dashboard_s": -1}, {"rest_s": -1, "dashboard_s": -1}])
async def test_a_worker_is_told_nothing_if_nobody_has_the_lease(leases: dict[str, float]) -> None:
    hub, state = _hub(**leases)
    newcomer = _socket()

    assert await _connects(hub, newcomer) is bool(leases)

    assert newcomer.sent == []
    assert state.worker_ws is newcomer
    assert state.hijack_session is state.hijack_owner is state.hijack_owner_expires_at is None


async def test_the_first_worker_of_a_session_is_told_nothing() -> None:
    hub, newcomer = TermHub(), _socket()
    with patch.object(connection, "close_replaced", AsyncMock()) as close_replaced:
        assert await _connects(hub, newcomer) is False
    assert newcomer.sent == []
    # It takes nobody's place.
    close_replaced.assert_not_called()


@pytest.mark.parametrize("leases", [{"rest_s": LEASE_S}, {"dashboard_s": LEASE_S}])
async def test_a_tunnel_is_told_nothing_and_the_lease_lives_on(leases: dict[str, float]) -> None:
    hub, state = _hub(**leases)
    tunnel = _socket()

    assert await _connects(hub, tunnel, is_tunnel_worker=True) is False

    assert tunnel.sent == []
    assert (state.worker_ws, state.is_tunnel_worker) == (tunnel, True)
    assert hub.is_hijacked(state)
    # The worker that takes its place is told.
    worker = _socket()
    assert await _connects(hub, worker) is False
    assert [frame["action"] for frame in worker.sent] == ["pause"]
    assert (state.worker_ws, state.is_tunnel_worker) == (worker, False)


async def test_one_that_arrived_before_is_not_told() -> None:
    hub, state = _hub(rest_s=LEASE_S)
    state.worker_arrival = 7
    older = _socket()
    with pytest.raises(connection.WorkerReplacedError):
        await hub.register_worker("w1", older, arrival=6)
    assert older.sent == []


async def test_a_worker_that_cannot_be_told_stands_all_the_same() -> None:
    """Its connection is gone, or does not read: whoever serves it finds that out."""
    hub, state = _hub(rest_s=LEASE_S)
    gone = _socket()
    gone.send_text = AsyncMock(side_effect=RuntimeError("is closed"))
    with patch.object(connection, "logger") as logger:
        await _connects(hub, gone)
    assert state.worker_ws is gone
    ((message, worker_id, why), _) = logger.debug.call_args
    assert (message % (worker_id, why)) == "pause_worker_failed worker_id=w1: RuntimeError"

    deaf, never = _socket(), asyncio.Event()

    async def hangs(_text: str) -> None:
        await never.wait()

    deaf.send_text = hangs
    with patch.object(lease, "_OWNED_INPUT_SEND_TIMEOUT_S", 0.01):
        await asyncio.wait_for(_connects(hub, deaf), 5)
    assert state.worker_ws is deaf


async def test_nobody_types_into_a_worker_that_is_being_told() -> None:
    hub, state = _hub(rest_s=LEASE_S)
    newcomer, told, go_on = _socket(), asyncio.Event(), asyncio.Event()
    keep = newcomer.send_text

    async def slowly(text: str) -> None:
        told.set()
        await go_on.wait()
        await keep(text)

    newcomer.send_text = slowly
    connecting = asyncio.create_task(hub.register_worker("w1", newcomer))
    await asyncio.wait_for(told.wait(), 2)
    typing = asyncio.create_task(hub.send_owned_worker("w1", {"type": "status"}, rest_hijack_id="h1"))
    release = asyncio.create_task(hub.release_rest_hijack("w1", "h1"))
    await asyncio.sleep(0.01)
    assert not typing.done()
    assert not release.done()
    go_on.set()
    newcomer.send_text = keep
    await asyncio.gather(connecting, typing, release)
    assert [frame.get("action") for frame in newcomer.sent] == ["pause", None]


async def test_a_worker_that_is_gone_while_it_is_told_does_not_stand() -> None:
    hub, state = _hub(rest_s=LEASE_S)
    stood, newcomer, told = state.worker_ws, _socket(), asyncio.Event()

    async def hangs(_text: str) -> None:
        told.set()
        await asyncio.Event().wait()

    newcomer.send_text = hangs
    connecting = asyncio.create_task(hub.register_worker("w1", newcomer))
    await asyncio.wait_for(told.wait(), 2)
    connecting.cancel()
    with pytest.raises(asyncio.CancelledError):
        await connecting
    assert state.worker_ws is stood
    assert not state.owned_input_fence.locked()


@pytest.mark.parametrize("tunnel", [False, True])
async def test_a_worker_that_takes_the_place_between_pause_and_lease_is_told_too(tunnel: bool) -> None:
    hub, state = _hub()
    state.input_mode = "hijack"
    first, browser, newcomer = state.worker_ws, _socket(), _socket()
    state.browsers[browser] = "admin"
    send_worker = hub.send_worker

    async def then_replaced(worker_id: str, msg: dict[str, Any], **how: Any) -> bool:
        sent = await send_worker(worker_id, msg, **how)
        if state.worker_ws is first:
            await _connects(hub, newcomer, is_tunnel_worker=tunnel)
        return sent

    with patch.object(hub, "send_worker", then_replaced):
        assert await browser_handlers._handle_hijack_request(hub, browser, "w1", "admin", False) is True

    assert state.hijack_owner is browser
    for told, times in ((first, 1), (newcomer, 0 if tunnel else 1)):
        assert [(frame["action"], frame["owner"]) for frame in told.sent] == [("pause", "dashboard")] * times


async def test_a_worker_that_is_gone_when_the_lease_is_taken_is_not_missed() -> None:
    hub, state = _hub()
    state.input_mode = "hijack"
    first, browser = state.worker_ws, _socket()
    state.browsers[browser] = "admin"
    acquire = hub.try_acquire_ws_hijack

    async def then_gone(worker_id: str, ws: Any) -> tuple[bool, str | None]:
        acquired = await acquire(worker_id, ws)
        state.worker_ws = None
        return acquired

    with patch.object(hub, "try_acquire_ws_hijack", then_gone):
        assert await browser_handlers._handle_hijack_request(hub, browser, "w1", "admin", False) is True
    assert len(first.sent) == 1
    newcomer = _socket()
    await _connects(hub, newcomer)
    assert [frame["action"] for frame in newcomer.sent] == ["pause"]
