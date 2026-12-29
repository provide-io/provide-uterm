#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever comes late to a shell sees its screen as those do who were there all the time."""

from __future__ import annotations

import asyncio
import hashlib
import json
from pathlib import Path
from typing import Any

import pytest

from provide.uterm.emulator import TerminalEmulator
from provide.uterm.shell._http import Answer
from provide.uterm.shell._output import BANNER, CLEAR_SCREEN, PROMPT
from provide.uterm.shell.commands.types import AnimatedResult
from provide.uterm.shell.terminal import UshellConnector
from provide.uterm.shell.terminal._kept_screen import KEPT_CHARS, KEPT_LINES, KeptScreen

ROWS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "ushellscreen_golden.json").read_text("utf-8")
)
HOME = "\x1b[H"


def _seen(output: str) -> tuple[str, dict[str, int]]:
    """What a terminal of the session's size shows after *output*, and where its cursor is."""
    terminal = TerminalEmulator(cols=80, rows=24, receive_encoding="utf-8")
    terminal.process(output.encode())
    return terminal.ansi_screen(), terminal.get_snapshot()["cursor"]


class _Session:
    """A shell, and somebody who watches it from the start."""

    def __init__(self, *results: Any) -> None:
        self.shell = UshellConnector("s1", config={"send": self._send})
        self.watched = ""
        if results:
            self._results = list(results)
            self.shell._dispatcher.dispatch = self._dispatch  # type: ignore[method-assign]

    async def _dispatch(self, _line: str) -> Any:
        return self._results.pop(0)

    async def _send(self, _method: str, _url: str, _body: Any, _max_bytes: int, _timeout_s: float) -> Answer:
        return Answer(200, b"page\n" * 40)

    def _watch(self, frames: list[dict[str, Any]]) -> None:
        self.watched += "".join(frame["data"] for frame in frames if frame["type"] == "term")

    async def type(self, keys: str) -> None:
        self._watch(await self.shell.handle_input(keys))

    async def poll(self) -> None:
        self._watch(await self.shell.poll_messages())

    async def clear(self) -> None:
        self._watch(await self.shell.clear())

    async def late(self) -> str:
        return str((await self.shell.get_snapshot())["screen"])


async def _session(*results: Any) -> _Session:
    session = _Session(*results)
    await session.shell.start()
    await session.poll()
    return session


async def test_nothing_is_shown_before_the_welcome() -> None:
    shell = UshellConnector("s1")
    await shell.start()
    snapshot = await shell.get_snapshot()
    # A cursor anywhere else would shift the welcome that comes next.
    assert (snapshot["screen"], snapshot["cursor"]) == ("", {"x": 0, "y": 0})


async def test_the_welcome_is_there_for_whoever_comes_next() -> None:
    session = await _session()
    assert await session.late() == BANNER + PROMPT


@pytest.mark.parametrize(
    "keys",
    [
        ["help\r"],
        ["help\r", "help\r", "help cast\r"],
        ["he"],
        ["help", "\x7f", "p\r", "ab"],
        ["nothing\r", "help\r", "clear\r"],
        ["help\r", "clear\r", "help clear\r", "x"],
        ["half", "\x03", "help clear\r"],
        ["fetch http://web.example/long\r", "help\r"],
    ],
)
async def test_a_late_viewer_sees_what_the_others_see(keys: list[str]) -> None:
    session = await _session()
    for some in keys:
        await session.type(some)
        assert _seen(await session.late()) == _seen(session.watched)


async def test_after_clear_nothing_is_left_of_what_was_there() -> None:
    session = await _session()
    await session.type("help\rhalf")
    await session.clear()
    assert await session.late() == CLEAR_SCREEN + PROMPT
    await session.type("help\r")
    await session.type("clear\r")
    assert await session.late() == CLEAR_SCREEN + PROMPT


async def test_a_picture_lies_over_the_text_that_was_there() -> None:
    picture = HOME + "####\r\n" * 3
    session = await _session(["======\r\n" + PROMPT], [picture + PROMPT])
    await session.type("help\r")
    await session.type("render\r")
    assert _seen(await session.late()) == _seen(session.watched)
    assert "####" in _seen(await session.late())[0].split("\n")[0]


async def test_a_picture_that_moves_does_not_pile_up() -> None:
    frames = [f"{HOME}\x1b[3{at}m###\x1b[0m\r\n" for at in range(8)]
    session = await _session(AnimatedResult(frames=frames, fps=1000, loop=False))
    await session.type("render\r")
    before = await session.late()
    while PROMPT not in session.watched[len(BANNER + PROMPT) + 2 :]:
        await session.poll()
        assert _seen(await session.late()) == _seen(session.watched)
    assert await session.late() == before + frames[-1] + PROMPT


async def test_only_what_was_handed_out_is_shown() -> None:
    # The others have not seen it either, and it is still to come for whoever is new.
    session = await _session(AnimatedResult(frames=["one", "two"], fps=1000, loop=False))
    await session.type("cast\r")
    before = await session.late()
    task = session.shell._animation_task
    assert task is not None
    await asyncio.wait({task}, timeout=10)
    assert await session.late() == before
    await session.poll()
    assert await session.late() == before + "onetwo" + PROMPT


def test_no_more_lines_are_kept_than_a_tall_terminal_shows() -> None:
    kept = KeptScreen()
    for at in range(3 * KEPT_LINES):
        kept.add(f"{at}\r\n")
    assert kept.text == "".join(f"{at}\r\n" for at in range(2 * KEPT_LINES, 3 * KEPT_LINES))


def test_lines_before_a_picture_stay_as_long_as_it_lies_over_them() -> None:
    kept = KeptScreen()
    text = "line\r\n" * KEPT_LINES
    kept.add(text)
    kept.add(HOME + "picture\r\n" * KEPT_LINES)
    assert kept.text == text + HOME + "picture\r\n" * KEPT_LINES
    kept.add("more\r\n")
    assert kept.text == "picture\r\n" * (KEPT_LINES - 1) + "more\r\n"


def test_what_is_kept_is_bounded_and_begins_with_a_line() -> None:
    kept = KeptScreen()
    kept.add("a" * 10 + "\n" + "b" * (KEPT_CHARS - 5))
    assert kept.text == "b" * (KEPT_CHARS - 5)
    kept.add("c" * KEPT_CHARS)
    assert kept.text == "c" * KEPT_CHARS


@pytest.mark.parametrize("row", ROWS["kept"], ids=lambda row: row["name"])
def test_corpus_kept(row: dict[str, Any]) -> None:
    kept = KeptScreen()
    for output, expected in row.get("steps", []):
        kept.add(output)
        assert kept.text == expected
    for text, times in row.get("made", []):
        kept.add(text * times)
    if "made" in row:
        assert len(kept.text) == row["length"]
        assert hashlib.sha256(kept.text.encode()).hexdigest() == row["sha256"]


@pytest.mark.parametrize("row", ROWS["sessions"], ids=lambda row: row["name"])
async def test_corpus_sessions(row: dict[str, Any]) -> None:
    session = await _session()
    for step in row["steps"]:
        if "type" in step:
            await session.type(step["type"])
        else:
            await session.clear()
        assert await session.late() == step["screen"]


@pytest.mark.parametrize(
    ("configured", "set_before"), [("open", None), ("hijack", None), ("open", "hijack"), ("hijack", "open")]
)
async def test_welcome_keeps_the_session_mode(configured: str, set_before: str | None) -> None:
    shell = UshellConnector("s1", config={"input_mode": configured})
    await shell.start()
    if set_before is not None:
        await shell.set_mode(set_before)
    hello, _ = await shell.poll_messages()
    assert hello["input_mode"] == (set_before or configured)
