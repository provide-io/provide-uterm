#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever joins is shown the present screen, and nobody else notices."""

from __future__ import annotations

import asyncio
import copy
from types import SimpleNamespace
from typing import Any, Literal
from unittest.mock import AsyncMock

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.uterm.bridge.schemas import SnapshotFrame
from provide.uterm.client import connect_test_ws
from provide.uterm.control_channel import ControlFrameDecoder, DataChunk
from provide.uterm.server.bridge.hub import TermHub, screen_for_one
from provide.uterm.server.bridge.hub.screen_for_one import is_for_those_who_wait
from provide.uterm.server.bridge.models import WorkerTermState
from provide.uterm.server.bridge.routes.websockets_worker import _build_worker_frame, _dispatch_worker_frame
from provide.uterm.server.runtime_helpers import answer_to

ID = "w1"


@pytest.mark.parametrize("tunnel", [False, True], ids=["hosted", "tunnel"])
def test_detaching_a_worker_forgets_only_a_tunnels_screen(tunnel: bool) -> None:
    snapshot = {"type": "snapshot", "screen": "last frame"}
    state = WorkerTermState(worker_ws=AsyncMock(), is_tunnel_worker=tunnel, last_snapshot=snapshot)
    state.detach_worker()
    assert state.worker_ws is None
    assert state.last_snapshot == (None if tunnel else snapshot)


def said(ws: AsyncMock) -> list[Any]:
    """What the socket was sent since it was last asked: frames, and output as text."""
    decoder = ControlFrameDecoder()
    chunks = [chunk for call in ws.send_text.call_args_list for chunk in decoder.feed(call.args[0])]
    ws.send_text.reset_mock()
    return [chunk.data if isinstance(chunk, DataChunk) else chunk.control for chunk in chunks]


def screens(ws: AsyncMock) -> list[str]:
    return [frame["screen"] for frame in said(ws) if not isinstance(frame, str) and frame["type"] == "snapshot"]


async def answer(hub: TermHub, worker: AsyncMock, screen: str, req_id: Any) -> None:
    msg = {"type": "snapshot", "screen": screen, "req_id": req_id}
    await _dispatch_worker_frame(hub, ID, "snapshot", _build_worker_frame("snapshot", msg), worker, req_id)


@pytest.fixture
async def hub() -> TermHub:
    return TermHub()


@pytest.fixture
async def worker(hub: TermHub) -> AsyncMock:
    worker = AsyncMock()
    await hub.register_worker(ID, worker)
    return worker


async def joined(hub: TermHub, role: str = "viewer") -> AsyncMock:
    browser = AsyncMock()
    await hub.register_browser(ID, browser, role)
    await hub.request_screen_for(ID, browser)
    return browser


async def test_the_answer_goes_to_who_joined_and_changes_nothing_else(hub: TermHub, worker: AsyncMock) -> None:
    holder = AsyncMock()
    await hub.register_browser(ID, holder, "admin")
    assert (await hub.try_acquire_ws_hijack(ID, holder))[0]
    await answer(hub, worker, "old", None)
    said(worker), said(holder)
    st = hub.registry.get(ID)
    assert st is not None
    before = copy.deepcopy((st.last_snapshot, list(st.events), st.event_seq, st.hijack_owner_expires_at))

    browser = await joined(hub)
    (question,) = said(worker)
    assert question["type"] == "snapshot_req"
    assert question["req_id"].startswith("join:")
    assert isinstance(question["ts"], float)
    await answer(hub, worker, "present", question["req_id"])

    (shown,) = said(browser)
    assert (shown["type"], shown["screen"]) == ("snapshot", "present")
    assert not {"req_id", "event_seq"} & shown.keys()
    assert said(holder) == []
    assert (st.last_snapshot, list(st.events), st.event_seq, st.hijack_owner_expires_at) == before

    # Nobody waits any more.
    await answer(hub, worker, "present", question["req_id"])
    assert said(browser) == said(holder) == []


async def test_many_who_join_are_one_question(hub: TermHub, worker: AsyncMock, monkeypatch: pytest.MonkeyPatch) -> None:
    now = 100.0
    monkeypatch.setattr(screen_for_one, "time", SimpleNamespace(monotonic=lambda: now, time=lambda: 7.0))
    browsers = [await joined(hub) for _ in range(5)]
    (question,) = said(worker)
    assert question["ts"] == 7.0
    now = 104.9
    browsers.append(await joined(hub))
    assert said(worker) == []
    # No answer: the next one asks again, and an answer is one for all of them.
    now = 105.0
    browsers.append(await joined(hub))
    (again,) = said(worker)
    assert again["req_id"] != question["req_id"]
    await answer(hub, worker, "present", question["req_id"])
    assert [screens(browser) for browser in browsers] == [["present"]] * 7
    # It was answered, so whoever comes now needs a question of its own.
    await joined(hub)
    assert len(said(worker)) == 1


async def test_whoever_left_is_not_kept_for_a_worker_that_never_answers(hub: TermHub, worker: AsyncMock) -> None:
    for _ in range(3):
        browser = await joined(hub)
        await hub.cleanup_browser_disconnect(ID, browser, False)
    last = await joined(hub)
    st = hub.registry.get(ID)
    assert st is not None
    assert st.awaiting_screen == {last}


async def test_a_browser_that_is_being_greeted_has_the_answer_held_for_it(hub: TermHub, worker: AsyncMock) -> None:
    other, browser = AsyncMock(), AsyncMock()
    await hub.register_browser(ID, other, "viewer", defer_broadcast=True)
    await hub.register_browser(ID, browser, "viewer", defer_broadcast=True)
    await hub.request_screen_for(ID, browser)
    await hub.broadcast(ID, {"type": "term", "data": "before", "ts": 1.0})
    await answer(hub, worker, "with before", said(worker)[0]["req_id"])
    await hub.broadcast(ID, {"type": "term", "data": "after", "ts": 1.0})
    assert said(browser) == []
    await hub.activate_browser_broadcasts(ID, browser)
    await hub.activate_browser_broadcasts(ID, other)
    shown = [frame if isinstance(frame, str) else frame["screen"] for frame in said(browser)]
    assert shown == ["with before", "after"]
    assert said(other) == ["before", "after"]


async def test_a_worker_that_does_not_name_the_question_answers_everybody(hub: TermHub, worker: AsyncMock) -> None:
    here = AsyncMock()
    await hub.register_browser(ID, here, "viewer")
    browser = await joined(hub)
    for req_id in (None, 7, "", "join", "r1", "Join:1"):
        await answer(hub, worker, "present", req_id)
        assert screens(here) == screens(browser) == ["present"]
    assert (await hub.get_last_snapshot(ID) or {})["screen"] == "present"


async def test_another_worker_ends_the_wait(hub: TermHub, worker: AsyncMock) -> None:
    browser = await joined(hub)
    (question,) = said(worker)
    second = AsyncMock()
    await hub.register_worker(ID, second)
    st = hub.registry.get(ID)
    assert st is not None
    assert (st.awaiting_screen, st.screen_asked_at) == (set(), None)
    await hub.request_screen_for(ID, browser)
    assert len(said(second)) == 1
    # What the first one still answers is not of this session any more.
    await answer(hub, worker, "of the first", question["req_id"])
    assert said(browser) == []
    await answer(hub, second, "of the second", "join:x")
    assert screens(browser) == ["of the second"]


async def test_nobody_is_asked_where_nobody_answers(hub: TermHub) -> None:
    browser = AsyncMock()
    await hub.request_screen_for(ID, browser)
    await hub.register_browser(ID, browser, "viewer")
    await hub.request_screen_for(ID, browser)
    agent = AsyncMock()
    await hub.register_worker(ID, agent, is_tunnel_worker=True)
    await hub.request_screen_for(ID, browser)
    agent.send_text.assert_not_called()
    agent.send_bytes.assert_not_called()
    await hub.set_worker_tunnel_flag(ID, False)
    await hub.request_screen_for(ID, AsyncMock())
    agent.send_text.assert_not_called()
    st = hub.registry.get(ID)
    assert st is not None
    assert (st.awaiting_screen, st.screen_asked_at) == (set(), None)


async def test_an_answer_for_a_session_that_is_gone_is_dropped(hub: TermHub, worker: AsyncMock) -> None:
    hub.registry.pop(ID)
    await answer(hub, worker, "present", "join:x")
    assert hub.registry.get(ID) is None


@pytest.mark.parametrize(
    ("req_id", "is_one"),
    [("join:", True), ("join:x", True), ("x-join:", False), ("", False), (None, False), (1, False)],
)
def test_what_is_told_by_the_id(req_id: Any, is_one: bool) -> None:
    assert is_for_those_who_wait(req_id) is is_one


def test_an_answer_has_the_id_of_its_question() -> None:
    screen = {"type": "snapshot", "screen": "x"}
    assert answer_to({"type": "snapshot_req", "req_id": "r1"}, screen) == {**screen, "req_id": "r1"}
    assert answer_to({"type": "snapshot_req"}, screen) is screen
    assert SnapshotFrame.model_validate({**screen, "req_id": "r1"}).req_id == "r1"


def test_over_the_sockets_during_the_hijack_of_somebody_else() -> None:
    hub = TermHub(resolve_browser_role=lambda _ws, _id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router())
    with TestClient(app) as client, connect_test_ws(client, f"/ws/worker/{ID}/term") as worker:
        first = worker.receive_json()
        worker.send_json({"type": "snapshot", "screen": "old", "req_id": first["req_id"]})
        with connect_test_ws(client, f"/ws/browser/{ID}/term") as holder:
            assert [holder.receive_json()["type"] for _ in range(2)] == ["hello", "hijack_state"]
            asked = worker.receive_json()
            assert asked["req_id"].startswith("join:")
            worker.send_json({"type": "snapshot", "screen": "old", "req_id": asked["req_id"]})
            assert [holder.receive_json()["screen"] for _ in range(2)] == ["old", "old"]
            holder.send_json({"type": "hijack_request"})
            assert worker.receive_json()["type"] == "control"
            assert holder.receive_json()["type"] == "hijack_state"
            with connect_test_ws(client, f"/ws/browser/{ID}/term") as browser:
                assert [browser.receive_json()["type"] for _ in range(2)] == ["hello", "hijack_state"]
                assert browser.receive_json()["screen"] == "old"
                asked = worker.receive_json()
                worker.send_json({"type": "snapshot", "screen": "present", "req_id": asked["req_id"]})
                assert browser.receive_json()["screen"] == "present"
                worker.send_json({"type": "snapshot", "screen": "for all"})
                assert holder.receive_json()["screen"] == browser.receive_json()["screen"] == "for all"


@pytest.fixture
def screen_alarm(monkeypatch: pytest.MonkeyPatch) -> asyncio.Event:
    gate = asyncio.Event()

    async def wait(seconds: float) -> None:
        assert seconds == 5
        await gate.wait()

    monkeypatch.setattr(screen_for_one, "_wait", wait)
    return gate


@pytest.mark.parametrize("mode", ["retry", "warn"])
async def test_one_timeout_for_those_still_waiting(mode: Literal["warn", "retry"], screen_alarm: asyncio.Event) -> None:
    hub = TermHub(join_screen_timeout=mode)
    worker, other = AsyncMock(), AsyncMock()
    await hub.register_worker(ID, worker)
    await hub.register_browser(ID, other, "viewer")
    waiting = await joined(hub)
    gone = await joined(hub)
    await hub.cleanup_browser_disconnect(ID, gone, False)
    state = hub.registry.get(ID)
    assert state and state.screen_timeout
    (first,) = said(worker)
    screen_alarm.set()
    await state.screen_timeout
    if mode == "retry":
        (second,) = said(worker)
        assert second["req_id"] != first["req_id"]
        assert is_for_those_who_wait(second["req_id"])
    else:
        assert said(worker) == []
        assert said(waiting) == [{"type": "error", "message": "The worker has not sent its current screen."}]
    assert said(gone) == said(other) == []
    await answer(hub, worker, "later", first["req_id"])
    assert screens(waiting) == ["later"]
    assert state.screen_timeout is None


@pytest.mark.parametrize("removed", ["session", "viewer"])
async def test_no_retry_when_the_session_or_last_viewer_is_gone(removed: str, screen_alarm: asyncio.Event) -> None:
    hub = TermHub(join_screen_timeout="retry")
    worker = AsyncMock()
    await hub.register_worker(ID, worker)
    viewer = await joined(hub)
    state = hub.registry.require(ID)
    timer = state.screen_timeout
    assert timer is not None
    (request,) = said(worker)

    # Model a timeout that sees a registry change before disconnect cleanup runs.
    if removed == "session":
        hub.registry.pop(ID)
    else:
        state.browsers.pop(viewer)
    screen_alarm.set()
    await timer
    assert request["type"] == "snapshot_req"
    assert said(worker) == said(viewer) == []


async def test_a_new_request_replaces_the_expired_timer(
    monkeypatch: pytest.MonkeyPatch, screen_alarm: asyncio.Event
) -> None:
    now = 100.0
    monkeypatch.setattr(screen_for_one, "time", SimpleNamespace(monotonic=lambda: now, time=lambda: 7.0))
    hub = TermHub(join_screen_timeout="warn")
    worker = AsyncMock()
    await hub.register_worker(ID, worker)
    first = await joined(hub)
    state = hub.registry.require(ID)
    original = state.screen_timeout
    assert original is not None

    now += screen_for_one.SCREEN_QUESTION_LOST_S
    second = await joined(hub)
    replacement = state.screen_timeout
    assert replacement is not None
    screen_alarm.set()
    _, result = await asyncio.gather(original, replacement, return_exceptions=True)
    assert original.cancelled()
    assert result is None
    earlier, latest = said(worker)
    assert earlier["req_id"] != latest["req_id"]
    assert said(first) == said(second) == [screen_for_one.SCREEN_WARNING]


@pytest.mark.parametrize("stop", ["leave", "replace", "answer", "broadcast", "disconnect"])
async def test_cancel_pending_timeout(stop: str, screen_alarm: asyncio.Event) -> None:
    hub = TermHub(join_screen_timeout="warn")
    worker = AsyncMock()
    await hub.register_worker(ID, worker)
    browser = await joined(hub)
    state = hub.registry.get(ID)
    assert state and state.screen_timeout
    timer = state.screen_timeout
    if stop == "leave":
        await hub.cleanup_browser_disconnect(ID, browser, False)
    elif stop == "replace":
        await hub.register_worker(ID, AsyncMock())
    elif stop == "disconnect":
        await hub.deregister_worker(ID, worker)
    else:
        await answer(hub, worker, "answer", "join:q" if stop == "answer" else None)
    screen_alarm.set()
    with pytest.raises(asyncio.CancelledError):
        await timer
    assert state.screen_timeout is None


async def test_a_committed_screen_cancels_the_pending_retry(screen_alarm: asyncio.Event) -> None:
    hub = TermHub(join_screen_timeout="retry")
    await hub.register_worker(ID, AsyncMock())
    viewer = await joined(hub)
    state = hub.registry.require(ID)
    timer = state.screen_timeout
    assert timer is not None and viewer in state.awaiting_screen
    try:
        await hub.router.commit_snapshot_event(ID, {"type": "snapshot", "screen": "current"})
        assert state.screen_timeout is None
        assert not state.awaiting_screen
    finally:
        screen_alarm.set()
        await asyncio.gather(timer, return_exceptions=True)


async def test_keep_requests_a_screen_without_scheduling_a_timeout(screen_alarm: asyncio.Event) -> None:
    hub = TermHub(join_screen_timeout="keep")
    worker = AsyncMock()
    await hub.register_worker(ID, worker)
    await joined(hub)
    (question,) = said(worker)
    assert question["type"] == "snapshot_req"
    assert hub.registry.require(ID).screen_timeout is None


@pytest.mark.parametrize("changed", ["worker", "timer", "neither"])
async def test_retry_belongs_to_its_original_worker_and_timer(
    changed: str, monkeypatch: pytest.MonkeyPatch, screen_alarm: asyncio.Event
) -> None:
    now = 10.0
    monkeypatch.setattr(screen_for_one, "time", SimpleNamespace(monotonic=lambda: now, time=lambda: 7.0))
    hub = TermHub(join_screen_timeout="retry")
    worker = AsyncMock()
    await hub.register_worker(ID, worker)
    await joined(hub)
    state = hub.registry.require(ID)
    timer = state.screen_timeout
    assert timer is not None
    if changed == "worker":
        state.worker_ws = AsyncMock()
    elif changed == "timer":
        state.screen_timeout = None
    send = AsyncMock()
    monkeypatch.setattr(hub, "send_worker", send)
    now += screen_for_one.SCREEN_QUESTION_LOST_S
    screen_alarm.set()
    await timer
    if changed == "neither":
        assert state.screen_asked_at == now
        send.assert_awaited_once()
        assert send.await_args is not None
        assert send.await_args.kwargs["expected_worker"] is worker
    else:
        send.assert_not_awaited()
