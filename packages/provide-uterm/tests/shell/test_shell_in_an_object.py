#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the shell does for a host that does not go on asking it, and that may be put to sleep."""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from typing import Any

import pytest

from provide.uterm.shell._output import BANNER, PROMPT, error_msg
from provide.uterm.shell.commands import AnimatedResult
from provide.uterm.shell.terminal._connector import MAX_PENDING, UshellConnector


async def _shell(answer: Callable[[str], Any] | None = None, **config: Any) -> tuple[UshellConnector, list[int]]:
    """A shell that was welcomed and answers every line with *answer*, and how much waited when it said so."""
    told: list[int] = []
    shell = UshellConnector(config=config, ready=lambda: told.append(len(shell._pending_frames)))
    await shell.start()
    await shell.poll_messages()
    if answer is not None:

        async def dispatch(line: str) -> Any:
            result = answer(line)
            return await result if asyncio.iscoroutine(result) else result

        shell._dispatcher.dispatch = dispatch  # type: ignore[method-assign]
    return shell, told


def _text(frames: list[dict[str, Any]]) -> list[str]:
    return [frame["data"] for frame in frames]


async def _until(true: Callable[[], bool]) -> None:
    async with asyncio.timeout(10):
        while not true():
            await asyncio.sleep(0.001)


async def test_it_says_when_something_waits() -> None:
    shell, told = await _shell(lambda _line: AnimatedResult(["a", "b"], fps=1000, loop=False))
    assert told == []
    await shell.handle_input("\r")
    await _until(lambda: len(told) == 3)
    assert told == [1, 2, 3]
    assert _text(await shell.poll_messages()) == ["a", "b", PROMPT]


@pytest.mark.parametrize("paused", [False, True])
async def test_what_moves_waits_for_whoever_does_not_take_it(paused: bool) -> None:
    frames = [str(number) for number in range(MAX_PENDING + 5)]
    shell, told = await _shell(lambda _line: AnimatedResult(frames, fps=100_000, loop=False))
    if paused:
        await shell.handle_control("flow_pause")
    await shell.handle_input("\r")
    if not paused:
        await _until(lambda: len(shell._pending_frames) == MAX_PENDING)
    await asyncio.sleep(0.05)
    assert len(shell._pending_frames) == (0 if paused else MAX_PENDING)
    await shell.handle_control("flow_resume")
    seen: list[str] = []
    async with asyncio.timeout(10):
        while seen[-1:] != [PROMPT]:
            seen += _text(await shell.poll_messages())
    assert seen == [*frames, PROMPT]


async def test_it_says_what_waited_while_nobody_could_follow() -> None:
    shell, told = await _shell(lambda _line: AnimatedResult(["a"], fps=1000, loop=False))
    await shell.handle_control("flow_resume")
    assert told == []
    await shell.handle_input("\r")
    await _until(lambda: len(shell._pending_frames) == 2)
    await shell.handle_control("flow_pause")
    assert await shell.poll_messages() == []
    told.clear()
    await shell.handle_control("flow_resume")
    assert told == [2]


async def test_what_is_typed_of_a_line_is_known_unless_something_goes_on() -> None:
    shell, _told = await _shell(lambda _line: AnimatedResult(["a"], fps=1000, loop=False))
    assert shell.typed == ""
    await shell.handle_input("he")
    assert shell.typed == "he"
    await shell.handle_input("\r")
    assert shell.typed is None
    await _until(lambda: len(shell._pending_frames) == 2)
    assert shell.typed is None
    await shell.poll_messages()
    await asyncio.sleep(0)
    assert shell.typed == ""


async def test_another_goes_on_with_the_line_that_was_typed() -> None:
    first, _told = await _shell()
    await first.handle_input("help cle")
    screen = (await first.get_snapshot())["screen"]
    assert screen == BANNER + PROMPT + "help cle"

    second = UshellConnector()
    second.go_on(screen, first.typed)
    assert second.is_connected()
    assert await second.poll_messages() == []
    snapshot = await second.get_snapshot()
    assert (snapshot["screen"], snapshot["cursor"]["x"]) == (screen, len(PROMPT) + 8)
    said = _text(await second.handle_input("\x7fear\r"))
    assert said[0] == "\b \bear\r\n"
    assert "terminal screen" in said[1]


async def test_another_begins_a_line_where_something_went_on() -> None:
    shell = UshellConnector()
    shell.go_on("a picture", None)
    assert (await shell.get_snapshot())["screen"] == "a picture"
    assert _text(await shell.poll_messages()) == [f"\r\n{PROMPT}"]
    assert (await shell.get_snapshot())["screen"] == f"a picture\r\n{PROMPT}"


async def test_a_command_that_takes_too_long_is_given_up() -> None:
    async def forever() -> None:
        await asyncio.Event().wait()

    shell, _told = await _shell(lambda line: forever() if line == "long" else [line, PROMPT], limit_s=0.05)
    async with asyncio.timeout(5):
        said = _text(await shell.handle_input("short\rlong\r"))
    assert said == [
        "short\r\nlong\r\n",
        "short",
        PROMPT,
        error_msg("this took longer than 0.05 s and was given up"),
        PROMPT,
    ]
    assert _text(await shell.handle_input("next\r")) == ["next\r\n", "next", PROMPT]


async def test_the_lines_of_one_paste_share_the_time() -> None:
    async def slow() -> list[str]:
        await asyncio.sleep(0.2)
        return ["done", PROMPT]

    shell, _told = await _shell(lambda _line: slow(), limit_s=0.3)
    async with asyncio.timeout(5):
        said = _text(await shell.handle_input("\r" * 20))
    assert said.count("done") == 1


async def test_where_nobody_waits_a_command_takes_its_time() -> None:
    shell, _told = await _shell(lambda _line: asyncio.sleep(0.05, ["done", PROMPT]))
    assert _text(await shell.handle_input("\r")) == ["\r\n", "done", PROMPT]


async def test_nothing_begins_to_move_once_it_ended() -> None:
    async def slow() -> AnimatedResult:
        await shell.stop()
        return AnimatedResult(["a"], fps=1000, loop=True)

    shell, told = await _shell(lambda _line: slow())
    assert _text(await shell.handle_input("\r")) == ["\r\n"]
    assert shell._animation_task is None
    await asyncio.sleep(0.02)
    assert told == []
