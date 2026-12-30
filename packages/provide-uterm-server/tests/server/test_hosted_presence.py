#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Hosted control turns with in-memory browsers and a manually advanced clock."""

from __future__ import annotations

import asyncio
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest

from provide.uterm.server import hosted_presence
from provide.uterm.server.config_schema import SessionDefinition


class _Room:
    def __init__(self, *, idle: int = 0) -> None:
        self.session = SessionDefinition(session_id="w", presence=True, auto_transfer_idle_s=idle)
        self.private = AsyncMock()
        self.browsers: dict[object, str] = {}
        self.principals: dict[object, SimpleNamespace] = {}
        self.hub = SimpleNamespace(
            registry={"w": SimpleNamespace(browsers=self.browsers, input_mode="open")},
            router=SimpleNamespace(broadcast=self.private),
            broadcast=AsyncMock(),
        )
        self.service = hosted_presence.HostedPresence(self.hub, lambda _: self.session)

    async def join(self, subject: str) -> object:
        ws = object()
        self.browsers[ws] = "operator"
        self.principals[ws] = SimpleNamespace(subject_id=subject, tenant_id="team")
        await self.service.on_browser_connect("w", ws, "operator", self.principals[ws])
        return ws

    async def send(self, ws: object, kind: str, **fields: object) -> None:
        await self.service.handle_message("w", ws, {"type": kind, **fields}, self.principals[ws])

    async def leave(self, ws: object) -> None:
        del self.browsers[ws]
        await self.service.on_browser_disconnect("w", ws)


async def test_unconfigured_room_can_close_without_any_control_request() -> None:
    room = _Room()
    room.service.definition = lambda _: None
    viewer = await room.join("reader")
    assert room.service.sync_config("w") == {"auto_transfer_idle_s": 30, "keystroke_queue": "display"}
    await room.send(viewer, "presence_update", typing=True)
    assert not room.service.turns
    await room.leave(viewer)
    room.service.reset("w")
    assert "w" not in room.service.connections
    assert not room.service.turns
    room.private.assert_not_awaited()


async def test_only_owner_typing_restarts_the_warning_and_handover(monkeypatch: pytest.MonkeyPatch) -> None:
    room = _Room(idle=30)
    now = 100.0
    sleepers: list[tuple[float, asyncio.Future[None]]] = []

    async def sleep(delay: float) -> None:
        wake = asyncio.get_running_loop().create_future()
        sleepers.append((delay, wake))
        try:
            await wake
        except asyncio.CancelledError:
            # Simulate a callback already waking as its replacement is scheduled.
            return

    clockwork = SimpleNamespace(sleep=sleep, current_task=asyncio.current_task, create_task=asyncio.create_task)
    monkeypatch.setattr(hosted_presence, "asyncio", clockwork)
    monkeypatch.setattr(hosted_presence, "clock", lambda: now)
    owner, waiter = await room.join("owner"), await room.join("next")
    await room.send(owner, "control_request")
    await room.send(waiter, "control_request")
    turn = room.service.turns["w"]
    room.private.reset_mock()

    async def advance(seconds: float) -> None:
        nonlocal now
        timer = turn.timer
        assert timer is not None
        await asyncio.sleep(0)
        delay, wake = sleepers.pop(0)
        assert delay == seconds
        now += seconds
        wake.set_result(None)
        await timer

    try:
        await advance(20)
        room.private.assert_awaited_once_with(
            "w",
            {
                "type": "auto_transfer_warning",
                "from_user_id": "team/owner",
                "to_user_id": "team/next",
                "seconds_remaining": 10,
            },
            only=frozenset({owner}),
        )
        old = turn.timer
        assert old is not None
        await asyncio.sleep(0)
        now += 2
        await room.send(waiter, "presence_update", typing=True)
        await room.send(owner, "presence_update", typing=False)
        assert turn.timer is old and turn.warned and turn.started == 100
        await room.send(owner, "presence_update", typing=True)
        replacement = turn.timer
        assert replacement is not None and replacement is not old
        await old
        delay, cancelled = sleepers.pop(0)
        assert delay == 10 and cancelled.cancelled()
        assert turn.timer is replacement and not turn.warned and turn.started == 122
        assert room.private.await_count == 1
        await advance(20)
        assert turn.warned and room.private.await_count == 2
        await advance(10)
        assert turn.timer is None and not turn.waiting
        assert room.private.await_args and room.private.await_args.args[1]["reason"] == "auto_idle"
        current = room.service.presence_stores["w"].get_owner()
        assert current is not None and current.user_id == "team/next"
    finally:
        room.service.reset("w")


@pytest.mark.parametrize("change", ["closed", "disabled", "viewer"])
async def test_idle_check_discards_an_ineligible_waiter_and_their_queue(change: str) -> None:
    room = _Room(idle=30)
    owner, waiter = await room.join("owner"), await room.join("next")
    await room.send(owner, "control_request")
    await room.send(waiter, "queued_input", keys="draft")
    turn = room.service.turns["w"]
    timer = turn.timer
    assert timer is not None and turn.buffers.get_queue_display(str(id(waiter))) == "draft"
    room.private.reset_mock()
    if change == "closed":
        room.hub.registry.clear()
    elif change == "disabled":
        room.session = room.session.model_copy(update={"presence": False})
    else:
        room.browsers[waiter] = "viewer"
    await room.service.tick("w")
    assert not turn.waiting and turn.timer is None
    with pytest.raises(asyncio.CancelledError):
        await timer
    assert turn.buffers.get_queue_display(str(id(waiter))) == ""
    await room.send(waiter, "control_request")
    assert not turn.waiting
    room.private.assert_not_awaited()


async def test_releasing_and_taking_control_clears_the_other_tab_queue() -> None:
    room = _Room()
    owner, first, second = await room.join("owner"), await room.join("next"), await room.join("next")
    await room.send(owner, "control_request")
    await room.send(first, "queued_input", keys="first")
    await room.send(second, "queued_input", keys="second")
    turn = room.service.turns["w"]
    assert set(turn.waiting) == {first, second} and turn.timer is None
    await room.send(owner, "control_request")
    assert room.service.presence_stores["w"].get_owner() is None
    assert room.private.await_args and room.private.await_args.args[1]["to_user_id"] == ""
    room.private.reset_mock()
    await room.send(first, "control_request")
    assert not turn.waiting and turn.buffers.get_queue_display(str(id(second))) == ""
    assert [(call.args[1]["queued_keys"], call.kwargs["only"]) for call in room.private.await_args_list] == [
        ("", {owner, second}),
        ("first", {first}),
    ]


async def test_last_waiter_gets_only_their_private_transfer_when_owner_leaves() -> None:
    room = _Room()
    owner, waiter = await room.join("owner"), await room.join("next")
    await room.send(owner, "control_request")
    await room.send(waiter, "queued_input", keys="draft")
    await room.leave(owner)
    room.private.reset_mock()
    await room.send(waiter, "control_request")
    room.private.assert_awaited_once_with(
        "w",
        {
            "type": "control_transfer",
            "from_user_id": "",
            "to_user_id": "team/next",
            "reason": "handover",
            "queued_keys": "draft",
        },
        only=frozenset({waiter}),
    )
    await room.leave(waiter)
    assert "w" not in room.service.turns
    await room.send(waiter, "control_request")
    assert "w" not in room.service.turns


async def test_only_nonempty_text_from_a_nonowner_can_enter_the_queue() -> None:
    room = _Room()
    owner, waiter = await room.join("owner"), await room.join("next")
    await room.send(owner, "control_request")
    room.private.reset_mock()
    for keys in ("", None, 1, ["draft"]):
        await room.send(waiter, "queued_input", keys=keys)
    await room.send(waiter, "queued_input")
    await room.send(waiter, "unrecognized", keys="draft")
    await room.send(owner, "queued_input", keys="draft")
    turn = room.service.turns["w"]
    assert not turn.waiting and turn.timer is None
    room.private.assert_not_awaited()


async def test_a_detached_idle_timer_cannot_issue_a_warning() -> None:
    room = _Room(idle=5)
    owner, waiter = await room.join("owner"), await room.join("next")
    await room.send(owner, "control_request")
    await room.send(waiter, "control_request")
    turn = room.service.turns["w"]
    stale = turn.timer
    assert stale is not None
    room.private.reset_mock()
    turn.timer = None
    try:
        await stale
        room.private.assert_not_awaited()
        assert not turn.warned
    finally:
        room.service.reset("w")


async def test_an_early_tick_preserves_the_next_waiter_through_a_transfer() -> None:
    room = _Room(idle=60)
    room.session.keystroke_queue = "replay"
    owner, first, second = await room.join("owner"), await room.join("first"), await room.join("second")
    try:
        await room.send(owner, "control_request")
        await room.send(first, "queued_input", keys="a")
        await room.send(second, "queued_input", keys="b")
        turn = room.service.turns["w"]
        room.private.reset_mock()
        await room.service.tick("w")
        room.private.assert_not_awaited()
        assert turn.timer is not None and not turn.warned
        await room.send(owner, "control_request")
        await room.send(first, "control_request")
        assert set(turn.waiting) == {second}
        assert turn.buffers.get_queue_display(str(id(second))) == "b"
        assert room.private.await_args and room.private.await_args.kwargs["only"] == {first}
        assert room.private.await_args.args[1]["queued_keys"] == "a"
    finally:
        room.service.reset("w")
