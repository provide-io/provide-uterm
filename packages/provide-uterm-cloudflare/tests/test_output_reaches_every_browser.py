#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser that says how much it has read is spared when it falls behind. Any other gets everything."""

from __future__ import annotations

import asyncio

import pytest
from cf_session_doubles import Edge, Socket

FLOW = {"BACKPRESSURE_HIGH_WATER_BYTES": "4096", "BACKPRESSURE_LOW_WATER_BYTES": "1024"}
CHUNK = "x" * 1000


class Watched:
    """A session with a worker, and browsers that watch it."""

    def __init__(self, **settings: str) -> None:
        self.edge = Edge(**{**FLOW, **settings})
        self.worker = Socket()

    async def start(self) -> Watched:
        self.worker = await self.edge.worker()
        await self.edge.say(self.worker, {"type": "snapshot", "screen": "before", "ts": 1.0})
        return self

    async def browser(self) -> Socket:
        browser = await self.edge.arriving_browser()
        for frame in self.worker.take():
            if frame["type"] == "snapshot_req":
                await self.edge.say(self.worker, {"type": "snapshot", "screen": "now", "req_id": frame["req_id"]})
        browser.take()
        return browser

    async def print(self, *chunks: str) -> None:
        for chunk in chunks:
            await self.edge.runtime.webSocketMessage(self.worker, chunk)

    async def ack(self, browser: Socket, total: int) -> None:
        await self.edge.say(browser, {"type": "ack", "bytes": total})

    def told(self) -> list[str]:
        """What the worker was asked since the last look."""
        return [frame.get("action") or frame["type"] for frame in self.worker.take()]


def _read(browser: Socket) -> int:
    return sum(len(frame["data"]) for frame in browser.take() if frame["type"] == "data")


def _screens(browser: Socket) -> list[str]:
    return [frame["screen"] for frame in browser.take() if frame["type"] == "snapshot"]


async def test_one_that_never_says_what_it_read() -> None:
    session = await Watched().start()
    browser = await session.browser()
    await session.print(*[CHUNK] * 20)
    assert _read(browser) == 20_000
    assert session.told() == []


async def test_one_that_falls_behind_misses_output_and_gets_the_screen_then() -> None:
    session = await Watched().start()
    slow, fast = await session.browser(), await session.browser()
    await session.ack(slow, 0)
    for n in range(1, 11):
        await session.print(CHUNK)
        await session.ack(fast, n * 1000)
    assert (_read(slow), _read(fast)) == (5000, 10_000)
    assert session.told() == []
    await session.ack(slow, 4500)
    assert _screens(slow) == ["before"]
    assert _screens(fast) == []
    assert session.told() == ["snapshot_req"]
    await session.print(CHUNK)
    assert _read(slow) == 1000


async def test_one_that_stopped_saying_so_gets_the_screen_and_everything_again() -> None:
    session = await Watched(BACKPRESSURE_ACK_GRACE_S="0.05").start()
    browser = await session.browser()
    fast = await session.browser()
    await session.ack(browser, 0)
    await session.print(*[CHUNK] * 5)
    await session.ack(fast, 5000)
    browser.take()
    await asyncio.sleep(0.06)
    await session.ack(fast, 5001)
    await session.print(CHUNK, CHUNK)
    frames = browser.take()
    assert [frame["type"] for frame in frames] == ["snapshot", "data", "data"]
    await session.print(*[CHUNK] * 20)
    assert _read(browser) == 20_000


async def test_the_worker_goes_on_when_nobody_reads_any_more() -> None:
    # It prints nothing while it is told to wait, and so nothing else would ask.
    session = await Watched(BACKPRESSURE_ACK_GRACE_S="0.05").start()
    browser = await session.browser()
    await session.ack(browser, 0)
    await session.print(*[CHUNK] * 5)
    assert session.told() == ["flow_pause"]
    await asyncio.sleep(0.15)
    assert session.told() == ["flow_resume", "snapshot_req"]


async def test_the_worker_goes_on_when_the_one_that_was_behind_leaves() -> None:
    session = await Watched().start()
    browser = await session.browser()
    await session.ack(browser, 0)
    await session.print(*[CHUNK] * 5)
    assert session.told() == ["flow_pause"]
    browser.closed = (1000, "")
    await session.edge.runtime.webSocketClose(browser, 1000, "", True)
    assert session.told() == ["flow_resume"]


@pytest.mark.parametrize("behind", [True, False])
async def test_a_worker_that_comes_back_is_told_whether_to_wait(behind: bool) -> None:
    # It may have been told to wait, by this runtime or by one that is no more,
    # and then lost its connection.
    session = await Watched().start()
    browser = await session.browser()
    await session.ack(browser, 0)
    await session.print(*[CHUNK] * 5)
    if not behind:
        session.worker.closed = (1006, "")
        await session.edge.runtime.webSocketClose(session.worker, 1006, "", False)
        await session.ack(browser, 5000)
    session.worker = await session.edge.arriving_worker()
    assert session.told() == ["flow_pause" if behind else "flow_resume", "snapshot_req"]


async def test_counting_goes_on_after_a_wake() -> None:
    session = await Watched().start()
    browser = await session.browser()
    await session.print(*[CHUNK] * 100)
    await session.ack(browser, 100_000)
    session.edge.wake()
    await session.ack(browser, 100_100)
    browser.take()
    await session.print(*[CHUNK] * 10)
    assert _read(browser) == 5000


async def test_what_is_read_is_counted_in_bytes() -> None:
    session = await Watched().start()
    slow, fast = await session.browser(), await session.browser()
    await session.ack(slow, 0)
    for n in range(1, 5):
        await session.print("\u20ac" * 1000)
        await session.ack(fast, n * 3000)
    assert (_read(slow), _read(fast)) == (2000, 4000)
