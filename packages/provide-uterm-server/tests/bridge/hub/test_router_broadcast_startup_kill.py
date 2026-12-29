#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Mutation kill-suite for the startup-window buffer and its flush.

``_buffer_for_startup_browsers`` walks every browser of a session and holds the
frame for the ones still starting up; ``activate_browser_broadcasts`` hands that
backlog over and lets the socket join the normal broadcast set. The existing
suite proves a buffered frame arrives -- it drives one browser at a time, which
is exactly the shape that cannot see any of the following:

*``continue`` is per-browser, not "stop here".* Three separate loop skips
(a browser that is already active, a coalesced snapshot, a browser at its cap)
each hand control to the NEXT browser. Turned into ``break`` they abandon
every browser after the first, and with a single browser in the session that is
indistinguishable from correct. Each is pinned with two browsers in states that
differ.

*The warning of a backlog that is too long.* The only signal of why a browser was
closed before it was shown anything.

*Leaving a failed socket pending.* Pending means the broadcast path skips it,
which is what you want for a socket that just failed a write. Discarding it
from the pending set instead puts a known-broken socket back into the fan-out.

*The flush timeout.* Without it, one socket that accepts no writes holds the
activation loop open forever, and the browser never joins the broadcast set.
"""

from __future__ import annotations

import asyncio
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from starlette.websockets import WebSocketDisconnect

from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server.bridge.browser_outbox import MAX_WAITING_CHARS
from provide.uterm.server.bridge.hub import TermHub, router_impl, startup_backlog

_WORKER = "w1"


def _http(index: int) -> dict[str, Any]:
    """An inspect row — buffered by append, so ordering and counts are visible."""
    return {"type": "http_req", "id": f"r{index}", "method": "GET", "url": f"/api/{index}", "_channel": "http"}


def _snapshot(screen: str) -> dict[str, Any]:
    return {"type": "snapshot", "screen": screen, "ts": 1.0}


def _delivered(ws: AsyncMock) -> list[str]:
    """The url (inspect row) or screen (snapshot) of each frame the socket got."""
    decoder = ControlFrameDecoder()
    seen: list[str] = []
    for call in ws.send_text.call_args_list:
        for event in decoder.feed(call.args[0]):
            payload = getattr(event, "control", None)
            if payload is not None:
                seen.append(str(payload.get("url") or payload.get("screen")))
    return seen


async def _hub() -> TermHub:
    hub = TermHub()
    await hub.register_worker(_WORKER, AsyncMock())
    return hub


async def _pending(hub: TermHub, role: str = "viewer") -> AsyncMock:
    ws = AsyncMock()
    await hub.register_browser(_WORKER, ws, role, defer_broadcast=True)
    return ws


# ---------------------------------------------------------------------------
# The loop skips — each must advance to the next browser, not abandon the rest
# ---------------------------------------------------------------------------


async def test_an_active_browser_does_not_stop_the_walk_at_the_ones_behind_it() -> None:
    """The first browser is already live, the second is still starting up.

    Registered in that order deliberately: ``break`` here would return before
    ever reaching the browser that actually needed the frame held.
    """
    hub = await _hub()
    active = AsyncMock()
    await hub.register_browser(_WORKER, active, "viewer")
    starting = await _pending(hub)

    await hub.broadcast(_WORKER, _http(0))
    await hub.activate_browser_broadcasts(_WORKER, starting)

    assert _delivered(starting) == ["/api/0"]


async def test_a_coalesced_snapshot_is_held_for_every_starting_browser() -> None:
    """Coalescing replaces the queued screen; it does not end the walk."""
    hub = await _hub()
    first = await _pending(hub)
    second = await _pending(hub)

    await hub.broadcast(_WORKER, _snapshot("old"))
    await hub.broadcast(_WORKER, _snapshot("new"))
    await hub.activate_browser_broadcasts(_WORKER, first)
    await hub.activate_browser_broadcasts(_WORKER, second)

    assert _delivered(first) == ["new"]
    assert _delivered(second) == ["new"]


async def test_a_browser_with_too_much_held_does_not_starve_one_with_room_left() -> None:
    hub = await _hub()
    full = await _pending(hub)
    for index in range(2):
        await hub.broadcast(_WORKER, {**_http(index), "body": "x" * MAX_WAITING_CHARS})

    fresh = await _pending(hub)
    await hub.broadcast(_WORKER, _http(9000))
    await hub.activate_browser_broadcasts(_WORKER, fresh)

    assert _delivered(fresh) == ["/api/9000"]
    assert hub._startup_pending_frames[full].too_much


async def test_the_warning_of_a_backlog_that_is_too_long_names_the_session(monkeypatch: pytest.MonkeyPatch) -> None:
    hub = await _hub()
    full = await _pending(hub)
    await hub.broadcast(_WORKER, {**_http(0), "body": "x" * MAX_WAITING_CHARS})
    recorder = MagicMock()
    monkeypatch.setattr(startup_backlog, "logger", recorder)

    with pytest.raises(WebSocketDisconnect):
        await hub.activate_browser_broadcasts(_WORKER, full)

    recorder.warning.assert_called_once_with("startup_backlog_too_long", worker_id=_WORKER)


# ---------------------------------------------------------------------------
# Activation
# ---------------------------------------------------------------------------


async def test_activation_forgets_the_queue_it_just_drained() -> None:
    """The socket's entry is removed, not merely emptied — it must not leak."""
    hub = await _hub()
    starting = await _pending(hub)
    await hub.broadcast(_WORKER, _http(0))

    await hub.activate_browser_broadcasts(_WORKER, starting)

    assert starting not in hub._startup_pending_frames


async def test_a_browser_that_left_mid_startup_stays_pending() -> None:
    """Both halves of the guard are required, so ``or`` cannot stand in for ``and``.

    A socket that is no longer a browser of this session must not be released
    into the broadcast set; pending is precisely what keeps the fan-out off it.
    """
    hub = await _hub()
    gone = await _pending(hub)
    hub.registry.get(_WORKER).browsers.pop(gone)

    await hub.activate_browser_broadcasts(_WORKER, gone)

    assert gone in hub._startup_pending_browsers


async def test_a_socket_that_never_accepts_its_backlog_is_given_up_on(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Without a per-send timeout the activation loop never returns at all.

    The outer ``wait_for`` is the assertion: a stalled flush would otherwise
    hold this browser mid-startup for the life of the session.
    """
    hub = await _hub()
    starting = await _pending(hub)
    await hub.broadcast(_WORKER, _http(0))
    monkeypatch.setattr(router_impl, "_BROADCAST_SEND_TIMEOUT_S", 0.05)
    stalled = asyncio.Event()

    async def _never_completes(_payload: str) -> None:
        await stalled.wait()

    starting.send_text.side_effect = _never_completes

    await asyncio.wait_for(hub.activate_browser_broadcasts(_WORKER, starting), timeout=2.0)

    assert starting in hub._startup_pending_browsers, "a socket that failed its flush stays pending"


async def test_a_failed_flush_says_which_session_lost_its_backlog(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The whole backlog is dropped here, so the worker id is the only record of it."""
    hub = await _hub()
    starting = await _pending(hub)
    await hub.broadcast(_WORKER, _http(0))
    starting.send_text.side_effect = RuntimeError("socket gone")
    recorder = MagicMock()
    monkeypatch.setattr(startup_backlog, "logger", recorder)

    await hub.activate_browser_broadcasts(_WORKER, starting)

    recorder.warning.assert_called_once_with("startup_frame_flush_failed", worker_id=_WORKER)


async def test_a_backlog_already_cleaned_up_by_a_disconnect_is_not_an_error() -> None:
    """The default on the pop is load-bearing, not defensive noise.

    The lock is released for the duration of the flush, and the route's own
    disconnect handler removes the same entry. A socket that drops mid-flush
    therefore reaches this line with its queue already gone, and popping
    without a default turns an ordinary disconnect into a ``KeyError`` raised
    out of the activation loop.
    """
    hub = await _hub()
    starting = await _pending(hub)
    await hub.broadcast(_WORKER, _http(0))

    async def _disconnect_then_fail(_payload: str) -> None:
        hub._startup_pending_frames.pop(starting, None)
        raise RuntimeError("socket gone")

    starting.send_text.side_effect = _disconnect_then_fail

    await hub.activate_browser_broadcasts(_WORKER, starting)

    assert starting in hub._startup_pending_browsers


async def test_what_came_during_a_flush_that_failed_is_dropped_too() -> None:
    hub = await _hub()
    starting = await _pending(hub)
    await hub.broadcast(_WORKER, _http(0))

    async def _said_meanwhile(_payload: str) -> None:
        await hub.broadcast(_WORKER, _http(1))
        raise RuntimeError("socket gone")

    starting.send_text.side_effect = _said_meanwhile
    await hub.activate_browser_broadcasts(_WORKER, starting)
    assert starting not in hub._startup_pending_frames


async def test_the_state_of_a_hijack_is_told_once_and_as_this_browser_sees_it() -> None:
    hub = await _hub()
    starting = await _pending(hub, "admin")
    await hub.broadcast_hijack_state(_WORKER)
    await hub.broadcast(_WORKER, _http(0))
    acquired, _reason = await hub.try_acquire_ws_hijack(_WORKER, starting)
    assert acquired
    await hub.broadcast_hijack_state(_WORKER)
    await hub.broadcast(_WORKER, _http(1))

    await hub.activate_browser_broadcasts(_WORKER, starting)

    decoder = ControlFrameDecoder()
    told = [event.control for call in starting.send_text.call_args_list for event in decoder.feed(call.args[0])]
    assert [frame["type"] for frame in told] == ["http_req", "hijack_state", "http_req"]
    assert told[1]["owner"] == "me"


@pytest.mark.parametrize(
    "kind", ["presence_sync", "presence_leave", "presence_update", "control_transfer", "fanout_input"]
)
@pytest.mark.parametrize("only_watches", [False, True])
async def test_what_is_for_the_people_is_not_for_one_that_only_watches(kind: str, only_watches: bool) -> None:
    hub = await _hub()
    greeted, starting = await _pending(hub), await _pending(hub)
    await hub.activate_browser_broadcasts(_WORKER, greeted)
    for ws in (greeted, starting):
        ws.state.uterm_only_watches = only_watches
        ws.send_text.reset_mock()

    await hub.broadcast(_WORKER, {"type": kind, "url": kind})
    await hub.broadcast(_WORKER, _http(1))
    await hub.activate_browser_broadcasts(_WORKER, starting)

    told = [] if only_watches else [kind]
    assert _delivered(greeted) == [*told, "/api/1"]
    # Where a cursor is, is not held for one that is still being greeted.
    held = [] if kind == "presence_update" else told
    assert _delivered(starting) == [*held, "/api/1"]


async def test_selected_recipients_apply_to_live_and_pending_delivery() -> None:
    hub = await _hub()
    first, second = AsyncMock(), AsyncMock()
    for active in (first, second):
        await hub.register_browser(_WORKER, active, "viewer")
    third, fourth = await _pending(hub), await _pending(hub)
    await hub.router.broadcast(_WORKER, _http(1), only=frozenset((first, third)))
    for pending in (third, fourth):
        await hub.activate_browser_broadcasts(_WORKER, pending)
    assert _delivered(first) == _delivered(third) == ["/api/1"]
    assert _delivered(second) == _delivered(fourth) == []
