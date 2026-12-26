#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a browser does not read stays in the memory of the object, so there is an end to it."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import Edge, Socket, for_everybody
from cf_withdrawal import Clock
from provide.uterm.cloudflare.do.session_runtime.flow_control import FlowController

GOLDEN: dict[str, Any] = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "cfflow_golden.json").read_text("utf-8")
)
HIGH, ROOM = 2048, 4096
IDLE_S = 14_400
SCREEN = {"type": "snapshot", "screen": "$ ", "cols": 80, "ts": 1}
TOO_SLOW = (1013, "reading too slowly")


@pytest.mark.parametrize("row", GOLDEN["no_room"], ids=lambda row: row["name"])
def test_when_there_is_no_more_room(row: dict[str, Any]) -> None:
    flow = FlowController(
        **{key: GOLDEN[key] for key in ("high_water", "low_water", "ack_grace_s", "room", "idle_s")},
    )
    for step in row["steps"]:
        what, number, now = step["do"], step["bytes"], step["at"]
        if what == "ack":
            flow.on_ack("a", number, now)
        elif what == "sent":
            flow.on_sent("a", number)
        elif what == "forget":
            flow.forget("a")
        elif what == "decide":
            flow.decide(now)
        assert (what, now, flow.misses("a", now), flow.is_lost("a", now), flow.is_congested("a")) == (
            *(what, now),
            *(step["misses"], step["is_lost"], step["is_congested"]),
        )
        assert ("a" in flow.take_recovered()) is step["recovered"]


class _Session:
    """A session that prints, somebody who fell silent, and somebody who said nothing of what they read."""

    def __init__(self, edge: Edge, clock: Clock, worker: Socket, slow: Socket) -> None:
        self.edge, self.clock, self.worker, self.slow = edge, clock, worker, slow
        self.quick = slow

    async def prints(self, frame: str | dict[str, Any]) -> None:
        if isinstance(frame, str):
            await self.edge.runtime.webSocketMessage(self.worker, frame)
        else:
            await self.edge.say(self.worker, frame)
        # Whoever is given up leaves by the way.
        for _ in range(5):
            await asyncio.sleep(0)


@pytest.fixture
async def session(monkeypatch: pytest.MonkeyPatch) -> _Session:
    clock = Clock(monkeypatch)
    edge = Edge(
        registry=for_everybody(),
        BACKPRESSURE_HIGH_WATER_BYTES=str(HIGH),
        BACKPRESSURE_LOW_WATER_BYTES="1024",
        BACKPRESSURE_ACK_GRACE_S="30",
        MAX_BUFFER_BYTES=str(ROOM),
    )
    worker = await edge.worker()
    session = _Session(edge, clock, worker, await edge.browser("viewer"))
    await session.prints(SCREEN)
    await edge.say(session.slow, {"type": "ack", "bytes": 0})
    await session.prints("x" * HIGH)
    session.slow.take()
    clock.wait(31)
    session.quick = await edge.browser("viewer", "another")
    for _ in range(20):
        await session.prints("y" * 500)
    session.quick.take()
    return session


def _kinds(socket: Socket) -> list[str]:
    return [frame["type"] for frame in socket.take()]


async def test_it_is_sent_no_more_output_than_there_is_room_for(session: _Session) -> None:
    unread = sum(len(message.encode()) for message in session.slow.sent)
    assert ROOM - 1000 < unread < HIGH + ROOM
    session.slow.take()
    await session.prints("more")
    await session.prints(SCREEN)
    await session.prints({"type": "analysis", "formatted": "kept", "ts": 1})
    assert _kinds(session.slow) == ["analysis"]
    # Nobody else notices.
    assert _kinds(session.quick) == ["data", "snapshot", "analysis"]


async def test_it_is_shown_the_screen_first_when_it_reads_again(session: _Session) -> None:
    session.slow.take()
    # Some of it is not enough.
    await session.edge.say(session.slow, {"type": "ack", "bytes": ROOM})
    await session.prints("left out")
    assert session.slow.take() == []
    await session.edge.say(session.slow, {"type": "ack", "bytes": 100_000})
    assert session.slow.take() == [SCREEN]
    await session.prints("next")
    assert [frame["data"] for frame in session.slow.take()] == ["next"]
    session.clock.wait(100)
    await session.prints("and next")
    assert [frame["data"] for frame in session.slow.take()] == ["and next"]


async def test_it_is_hung_up_on_when_what_it_may_not_miss_is_too_much_too(session: _Session) -> None:
    note = {"type": "analysis", "formatted": "z" * 1000, "ts": 1}
    for _ in range(3):
        await session.prints(note)
    assert session.slow.closed is None
    session.quick.take()
    for _ in range(2):
        await session.prints(note)
    assert session.slow.closed == TOO_SLOW
    assert _kinds(session.quick) == ["analysis", "analysis"]
    assert session.quick.closed is None


async def test_it_is_hung_up_on_after_as_long_as_an_idle_connection_lasts(session: _Session) -> None:
    session.clock.wait(IDLE_S - 1)
    await session.prints("y")
    assert session.slow.closed is None
    session.clock.wait(2)
    await session.prints("y")
    assert session.slow.closed == TOO_SLOW


async def test_whoever_is_hung_up_on_gives_the_hijack_back(session: _Session) -> None:
    holder = await session.edge.browser("admin", "holder")
    await session.edge.say(holder, {"type": "hijack_request"})
    await session.edge.say(holder, {"type": "ack", "bytes": 0})
    assert session.edge.runtime.hijack.session is not None
    note = {"type": "analysis", "formatted": "z" * 2000, "ts": 1}
    for _ in range(8):
        await session.prints(note)
    assert holder.closed == TOO_SLOW
    assert session.edge.runtime.hijack.session is None
    # The runtime says later that it is closed, and that is nothing new.
    session.quick.take()
    await session.edge.runtime.webSocketClose(holder, *TOO_SLOW)
    assert session.quick.take() == []
