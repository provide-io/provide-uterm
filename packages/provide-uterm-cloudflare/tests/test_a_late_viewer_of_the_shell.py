#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever comes late to the shell at the edge sees its screen as the others do."""

from __future__ import annotations

import pytest
from cf_session_doubles import Edge, Socket, signed_in

from provide.uterm.shell._output import BANNER, CLEAR_SCREEN, PROMPT

SHELL = "ushell-1"
ADMIN = signed_in("admin", "carol")
BROWSER = f"/ws/browser/{SHELL}/term"


class _Viewer:
    """Paints a snapshot anew, and goes on from there with the output."""

    def __init__(self, edge: Edge, socket: Socket) -> None:
        self.edge, self.socket, self._shown = edge, socket, ""

    @classmethod
    async def of(cls, edge: Edge) -> _Viewer:
        return cls(edge, await edge.join(BROWSER, ADMIN))

    @property
    def shown(self) -> str:
        for frame in self.socket.take():
            if frame["type"] == "snapshot":
                self._shown = frame["screen"]
            elif frame["type"] == "data":
                self._shown += frame["data"]
        return self._shown

    async def type(self, keys: str) -> None:
        await self.edge.say(self.socket, {"type": "input", "data": keys})


@pytest.fixture
def edge() -> Edge:
    return Edge(SHELL)


async def test_the_welcome_and_all_that_came_after_it(edge: Edge) -> None:
    first = await _Viewer.of(edge)
    assert first.shown == BANNER + PROMPT
    assert (await _Viewer.of(edge)).shown == BANNER + PROMPT
    for keys in ("help clear\r", "he", "\x7f", "nothing\r"):
        await first.type(keys)
        assert (await _Viewer.of(edge)).shown == first.shown
    assert first.shown.startswith(BANNER)


async def test_nothing_of_the_past_after_a_clear(edge: Edge) -> None:
    first = await _Viewer.of(edge)
    await first.type("help\r")
    await first.type("clear\r")
    assert (await _Viewer.of(edge)).shown == CLEAR_SCREEN + PROMPT
    await first.type("help clear\rhalf")
    assert (await edge.ask(f"/api/sessions/{SHELL}/clear", method="POST", headers=ADMIN))[0] == 200
    assert first.shown.endswith(CLEAR_SCREEN + PROMPT)
    assert (await _Viewer.of(edge)).shown == CLEAR_SCREEN + PROMPT
    # The line that was half typed went with it.
    await first.type("help clear\r")
    assert "unknown command" not in first.shown


async def test_whoever_asks_without_a_terminal_sees_it_too(edge: Edge) -> None:
    first = await _Viewer.of(edge)
    await first.type("help clear\r")
    status, answer = await edge.ask(f"/api/sessions/{SHELL}/snapshot", headers=ADMIN)
    assert (status, answer["snapshot"]["screen"], answer["prompt_id"]) == (200, first.shown, "ushell_prompt")


async def test_asked_for_the_screen_it_answers_with_all_of_it(edge: Edge) -> None:
    first, second = await _Viewer.of(edge), await _Viewer.of(edge)
    await first.type("help clear\r")
    before = first.shown
    await edge.say(second.socket, {"type": "snapshot_req"})
    assert (first.shown, second.shown) == (before, before)


async def test_a_shell_that_nobody_opened_is_cleared_as_any_other_session(edge: Edge) -> None:
    assert (await edge.ask(f"/api/sessions/{SHELL}/clear", method="POST", headers=ADMIN))[0] == 200
    assert (await _Viewer.of(edge)).shown == BANNER + PROMPT


async def test_who_fell_behind_is_shown_the_whole_screen() -> None:
    edge = Edge(SHELL, BACKPRESSURE_HIGH_WATER_BYTES="4096", BACKPRESSURE_LOW_WATER_BYTES="1024")
    fast, slow = await _Viewer.of(edge), await _Viewer.of(edge)
    await edge.say(slow.socket, {"type": "ack", "bytes": 0})
    for turn in range(1, 9):
        await fast.type("help\r")
        await edge.say(fast.socket, {"type": "ack", "bytes": turn << 30})
    assert slow.shown != fast.shown
    await edge.say(slow.socket, {"type": "ack", "bytes": 1 << 30})
    assert slow.shown == fast.shown
    await fast.type("help clear\r")
    assert slow.shown == fast.shown
