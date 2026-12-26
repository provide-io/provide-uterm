#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for browsers that read more slowly than a session prints.

``limits``: how many characters may wait for one browser (``waiting``), and with
how many it is ``far_behind``. The connection itself is taken to hold nothing: a
frame is with the browser once that has read it, and one more is on its way.

A row is one session with ``browsers``, and what happens to it, in order
(``steps``):

* ``send``: ``frames`` go to all of them, one after the other. A frame is
  ``[kind, characters]``: ``term`` is terminal output, ``snapshot`` a screen,
  and ``other`` any other control frame. ``held_up`` says whether the sender
  still waited when each browser had taken what it would.
* ``reads``: a ``browser`` reads so many ``frames``, or null for all there are,
  and any that come from here on.
* ``silent``: the browsers that do not read go on so until a sender gives up
  waiting for them.
* ``idle``: they do for as long as an idle connection may last.

``got`` is what each browser read, in order: the number of the frame, counted
from the first that was sent, or ``last screen`` for the screen that it is sent
when it reads again after output was dropped. ``closed`` is the code and the
reason with which it was closed, null for one that is still there. ``asked`` is
how often the worker was asked for a new screen.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_slowbrowser_golden.py
"""

from __future__ import annotations

import asyncio
import json
import selectors
from pathlib import Path
from typing import Any

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge.browser_outbox import (
    _HOLD_UP_S,
    FAR_BEHIND_CHARS,
    MAX_WAITING_CHARS,
    BrowserOutbox,
    SessionPace,
)

OUT = Path(__file__).with_name("slowbrowser_golden.json")
IDLE_S = 600.0

K = 1024
LINE = ["term", 64 * K]
SCREEN = ["snapshot", 64 * K]
OTHER = ["other", 64 * K]


def send(*frames: list[Any]) -> dict[str, Any]:
    return {"send": list(frames)}


def reads(browser: str, frames: int | None = None) -> dict[str, Any]:
    return {"reads": browser, "frames": frames}


SILENT = {"silent": True}
IDLE = {"idle": True}

ROWS: list[tuple[str, list[str], list[dict[str, Any]]]] = [
    ("one that keeps up", ["a"], [reads("a"), send(LINE, SCREEN, OTHER, LINE)]),
    ("a little behind", ["a"], [send(LINE, LINE, OTHER), reads("a")]),
    ("frame by frame", ["a"], [send(LINE, LINE, OTHER), reads("a", 1), send(SCREEN), reads("a")]),
    ("alone and far behind", ["a"], [send(*[LINE] * 7), reads("a", 3), send(LINE), reads("a")]),
    ("alone and far behind, and reads on", ["a"], [send(*[LINE] * 40), reads("a")]),
    ("one far behind, and one that keeps up", ["a", "b"], [reads("b"), send(*[LINE] * 10), reads("a")]),
    ("both far behind", ["a", "b"], [send(*[LINE] * 7), reads("b", 4), reads("a"), reads("b")]),
    ("as much as may wait", ["a", "b"], [reads("b"), send(*[LINE] * 17), reads("a")]),
    ("one character more", ["a", "b"], [reads("b"), send(*[LINE] * 17, ["term", 1]), reads("a")]),
    (
        "what was read makes room",
        ["a", "b"],
        [reads("b"), send(*[LINE] * 17), reads("a", 2), send(LINE, LINE), send(["term", 1]), reads("a")],
    ),
    (
        "as much as may wait of what is kept",
        ["a", "b"],
        [reads("b"), send(LINE, *[OTHER] * 16, ["term", 1]), reads("a"), send(LINE)],
    ),
    ("dropped output, and the last screen", ["a", "b"], [reads("b"), send(*[LINE] * 30), reads("a"), send(LINE)]),
    (
        "what is no output is kept",
        ["a", "b"],
        [reads("b"), send(LINE, OTHER, *[LINE] * 20, ["other", 10]), reads("a"), send(LINE)],
    ),
    (
        "screens are dropped too, but for the last",
        ["a", "b"],
        [reads("b"), send(*[SCREEN] * 30), reads("a"), send(SCREEN)],
    ),
    (
        "dropped twice",
        ["a", "b"],
        [reads("b"), send(*[LINE] * 20), reads("a", 3), send(*[LINE] * 20), reads("a")],
    ),
    ("too much that is kept", ["a", "b"], [reads("b"), send(*[OTHER] * 18), reads("a"), send(LINE)]),
    ("one that reads nothing", ["a"], [send(*[LINE] * 7), SILENT, send(*[LINE] * 20), reads("a"), send(LINE)]),
    ("reads nothing until it is idle", ["a", "b"], [reads("b"), send(LINE, LINE), IDLE, send(LINE)]),
]


class _Browser:
    """The connection to one browser: a send is done once the browser read it."""

    def __init__(self, name: str) -> None:
        self.name = name
        self.got: list[Any] = []
        self.closed: list[Any] | None = None
        self.asked = 0
        self._may_read = asyncio.Semaphore(0)
        self._reads_on = False
        # As uvicorn has it.
        self.scope = {"type": "websocket", "path": "/", "headers": [], "query_string": b"", "app": None}

    def reads(self, frames: int | None) -> None:
        if frames is None:
            self._reads_on = True
        for _ in range(1 if frames is None else frames):
            self._may_read.release()

    async def receive(self) -> dict[str, Any]:
        return {"type": "websocket.connect"}

    async def send(self, message: dict[str, Any]) -> None:
        if message["type"] == "websocket.close":
            self.closed = [message["code"], message["reason"]]
        if message["type"] != "websocket.send":
            return
        if not self._reads_on:
            await self._may_read.acquire()
        self.got.append(_number(message["text"]))


def _frame(number: int, kind: str, characters: int) -> str:
    """A frame of so many characters that begins with its number."""
    if kind == "term":
        return f"{number}|".ljust(characters, ".")
    bare = len(encode_control_frame({"type": kind, "x": f"{number}|"}))
    return encode_control_frame({"type": kind, "x": f"{number}|" + "." * (characters - bare)})


def _number(text: str) -> Any:
    head = text.split("|")[0]
    return "last screen" if head.endswith("last") else int(head.split('"')[-1])


class _QuickTime(asyncio.SelectorEventLoop):
    """A loop whose clock goes on at once to the next thing that is due."""

    def __init__(self) -> None:
        self._now = 0.0
        select = (selector := selectors.DefaultSelector()).select

        def at_once(timeout: float | None = None) -> Any:
            self._now += timeout or 0.0
            return select(0)

        selector.select = at_once  # type: ignore[method-assign]
        super().__init__(selector)

    def time(self) -> float:
        return self._now


async def _settled() -> None:
    """Until nothing moves any more, well before anybody gives up."""
    await asyncio.sleep(_HOLD_UP_S / 4)


async def _row(name: str, names: list[str], steps: list[dict[str, Any]]) -> dict[str, Any]:
    from starlette.websockets import WebSocket

    pace = SessionPace()
    browsers = {browser: _Browser(browser) for browser in names}
    outboxes: dict[str, BrowserOutbox] = {}
    gone: set[str] = set()

    async def last_screen() -> str:
        return encode_control_frame({"type": "snapshot", "x": "last|"})

    for browser in browsers.values():

        async def ask(browser: _Browser = browser) -> None:
            browser.asked += 1

        under = WebSocket(browser.scope, browser.receive, browser.send)
        outbox = BrowserOutbox(under, pace, idle_limit_s=IDLE_S, last_screen=last_screen, ask_for_screen=ask)
        await outbox.socket.accept()
        outboxes[browser.name] = outbox

    async def to_all(frames: list[str]) -> None:
        for frame in frames:
            there = [each for each in names if each not in gone]
            results = await asyncio.gather(
                *(outboxes[each].socket.send_text(frame) for each in there), return_exceptions=True
            )
            gone.update(each for each, result in zip(there, results, strict=True) if result is not None)

    count = 0
    sender: asyncio.Task[None] | None = None
    said = []
    for step in steps:
        more: dict[str, Any] = {}
        if "send" in step:
            if sender is not None:
                await sender
            frames = [_frame(count + at, *frame) for at, frame in enumerate(step["send"])]
            count += len(frames)
            sender = asyncio.create_task(to_all(frames))
            await _settled()
            more = {"held_up": not sender.done()}
        elif "reads" in step:
            browsers[step["reads"]].reads(step["frames"])
            await _settled()
        else:
            await asyncio.sleep(2 * (_HOLD_UP_S if "silent" in step else IDLE_S))
        said.append({**step, **more})
    if sender is not None:
        await sender
    await _settled()
    for outbox in outboxes.values():
        await outbox.stop()
    return {
        "name": name,
        "steps": said,
        "browsers": {
            browser.name: {"got": browser.got, "closed": browser.closed, "asked": browser.asked}
            for browser in browsers.values()
        },
    }


async def corpus() -> dict[str, Any]:
    return {
        "limits": {"waiting": MAX_WAITING_CHARS, "far_behind": FAR_BEHIND_CHARS},
        "rows": [await _row(*row) for row in ROWS],
    }


def main() -> None:
    with asyncio.Runner(loop_factory=_QuickTime) as runner:
        recorded = runner.run(corpus())
    OUT.write_text(json.dumps(recorded, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
