#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for browsers that a session is ahead of.

``limits``: how many characters may wait for one browser (``waiting``), and with
how many it is ``far_behind``. The connection itself is taken to hold nothing: a
frame is with the browser once that has read it, and one more is on its way.

A row is one session with ``browsers``, and what happens to it, in order
(``steps``):

* ``send``: ``frames`` go to all of them, one after the other. A frame is
  ``[kind, characters]``: ``term`` is terminal output, ``snapshot`` a screen,
  and ``other`` any other control frame. ``held_up`` says whether the sender
  still waited when each browser had taken what it would.
* ``at_once``: the same, but as many senders send one each at the same moment, and
  ``then_reads`` is the browser that reads all there are before any of them has
  waited long enough to leave its frame to the outbox.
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

``connecting``: a browser that is registered and still being greeted. ``screen``
says whether the session had one by then. ``frames`` are broadcast to the session
meanwhile, each a kind and its characters as it is sent; ``got`` is what the
browser is sent once it was greeted, as above, and ``hijack_state`` for the state
of the hijack at that time. A frame of the kind ``live`` is output that comes
after that. The bounds are the same, and so is what happens past them.

``connecting_policy``: the same with an output policy, which may ``fail``, for
each ``role``; it hides the word SECRET from a viewer. ``ended`` says whether the
connection ends without another frame.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_slowbrowser_golden.py
"""

from __future__ import annotations

import asyncio
import json
import re
import selectors
from pathlib import Path
from typing import Any
from unittest import mock

from starlette.websockets import WebSocket, WebSocketDisconnect

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server.bridge.browser_outbox import (
    _HOLD_UP_S,
    FAR_BEHIND_CHARS,
    MAX_WAITING_CHARS,
    BrowserOutbox,
    SessionPace,
)
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.ext import RedactionRule
from provide.uterm.server.bridge.hub.refusals import OutputPolicyUnavailableError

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


def at_once(browser: str, *frames: list[Any]) -> dict[str, Any]:
    return {"at_once": list(frames), "then_reads": browser}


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
    ("behind for a moment", ["a"], [at_once("a", LINE, LINE, OTHER), send(LINE)]),
    ("dropped output within a moment", ["a"], [at_once("a", *[LINE] * 18), send(LINE)]),
    ("dropped output within a moment, but for the rest", ["a"], [at_once("a", OTHER, OTHER, *[LINE] * 16), send(LINE)]),
    ("too much that is kept within a moment", ["a"], [at_once("a", *[OTHER] * 18), send(LINE)]),
    ("too much that is kept", ["a", "b"], [reads("b"), send(*[OTHER] * 18), reads("a"), send(LINE)]),
    ("one that reads nothing", ["a"], [send(*[LINE] * 7), SILENT, send(*[LINE] * 20), reads("a"), send(LINE)]),
    ("reads nothing until it is idle", ["a", "b"], [reads("b"), send(LINE, LINE), IDLE, send(LINE)]),
]


TERM, SNAPSHOT, HTTP = ["term", 100], ["snapshot", 200], ["http_req", 200]
LIVE = ["live", 10]
HALF = MAX_WAITING_CHARS // 2

CONNECTING: list[tuple[str, bool, list[list[Any]]]] = [
    ("nothing is said", True, [LIVE]),
    ("output", True, [TERM, TERM, LIVE]),
    ("output of a session that never had a screen", False, [TERM, TERM, LIVE]),
    ("a screen stands for the output before it", True, [TERM, TERM, SNAPSHOT, TERM, LIVE]),
    ("only the last screen", True, [SNAPSHOT, TERM, SNAPSHOT, LIVE]),
    ("requests stay where they are", True, [HTTP, TERM, HTTP, SNAPSHOT, TERM, HTTP]),
    (
        "what else is said",
        True,
        [
            [kind, 200]
            for kind in (
                "status",
                "analysis",
                "worker_connected",
                "worker_disconnected",
                "input_mode_changed",
                "presence_sync",
                "presence_leave",
                "control_transfer",
            )
        ],
    ),
    ("where a cursor is", True, [["presence_update", 200], TERM]),
    ("the hijack, once", True, [["hijack_state", 0], TERM, ["hijack_state", 0], TERM]),
    ("as much output as may wait", True, [["term", HALF], ["term", HALF], LIVE]),
    ("one character more", True, [["term", HALF], ["term", HALF], ["term", 1], LIVE]),
    ("dropped output, and no screen", False, [["term", HALF], ["term", HALF], ["term", 1], LIVE]),
    ("requests outlast dropped output", True, [HTTP, ["term", HALF], ["term", HALF], HTTP, TERM, LIVE]),
    ("a screen makes room", True, [["term", HALF], ["term", HALF], SNAPSHOT, ["term", HALF], LIVE]),
    ("as many requests as may wait", True, [["http_req", HALF], ["http_req", HALF], LIVE]),
    ("too many requests", True, [["http_req", HALF], ["http_req", HALF], HTTP, LIVE]),
]


class _Policy:
    def __init__(self, *, fails: bool) -> None:
        self._fails = fails

    async def get_redaction_rules(self, context: Any) -> list[RedactionRule]:
        if self._fails:
            raise RuntimeError("no answer")
        return [RedactionRule(pattern="SECRET", replacement="[X]")] if context.role == "viewer" else []


class _Socket(mock.AsyncMock):
    """The socket of a browser as the hub takes it."""

    def got(self) -> list[Any]:
        """What was sent, decoded; output that is one after the other as one."""
        decoder = ControlFrameDecoder()
        got: list[Any] = []
        for call in self.send_text.await_args_list:
            for event in decoder.feed(call.args[0]):
                if not hasattr(event, "data"):
                    got.append(event.control)
                elif got and isinstance(got[-1], str):
                    got[-1] += event.data
                else:
                    got.append(event.data)
        return got


async def _connecting(name: str, screen: bool, frames: list[list[Any]]) -> dict[str, Any]:
    hub = TermHub()
    worker, browser = _Socket(), _Socket()
    await hub.register_worker("w", worker)
    state = hub.registry.require("w")
    if screen:
        state.last_snapshot = {"type": "snapshot", "x": "last|"}
    await hub.register_browser("w", browser, "viewer", defer_broadcast=True)
    worker.send_text.reset_mock()
    greeted = False
    closed = None

    async def greet() -> None:
        nonlocal greeted, closed
        greeted = True
        try:
            await hub.activate_browser_broadcasts("w", browser)
        except WebSocketDisconnect as ended:
            closed = [ended.code, ended.reason]

    for number, (kind, characters) in enumerate(frames):
        if kind == "live" and not greeted:
            await greet()
        if kind == "hijack_state":
            await hub.broadcast_hijack_state("w")
        elif kind in ("term", "live"):
            await hub.broadcast("w", {"type": "term", "data": _frame(number, "term", characters)})
        else:
            channel = {"_channel": "http"} if kind == "http_req" else {}
            bare = len(encode_control_frame({"type": kind, **channel, "x": f"{number}|"}))
            frame = {"type": kind, **channel, "x": f"{number}|" + "." * (characters - bare)}
            if kind == "snapshot":
                state.last_snapshot = frame
            await hub.broadcast("w", frame)
    if not greeted:
        await greet()
    got: list[Any] = []
    for sent in browser.got():
        if isinstance(sent, str):
            got += [int(number) for number in re.findall(r"(\d+)\|", sent)]
        elif sent["type"] == "hijack_state":
            got.append("hijack_state")
        else:
            number = sent["x"].split("|")[0]
            got.append("last screen" if number == "last" else int(number))
    return {
        "name": name,
        "screen": screen,
        "frames": frames,
        "got": got,
        "closed": closed,
        "asked": len(worker.got()),
    }


async def _connecting_policy(role: str, fails: bool, frames: list[dict[str, Any]]) -> dict[str, Any]:
    hub = TermHub(output_policy_gate=_Policy(fails=fails))
    await hub.register_worker("w", _Socket())
    browser = _Socket()
    browser.state.uterm_principal = None
    await hub.register_browser("w", browser, role, defer_broadcast=True)
    for frame in frames:
        await hub.broadcast("w", frame)
    try:
        await hub.activate_browser_broadcasts("w", browser)
        ended = False
    except OutputPolicyUnavailableError:
        ended = True
    return {"role": role, "fail": fails, "frames": frames, "got": browser.got(), "ended": ended}


SECRETS: list[dict[str, Any]] = [
    {"type": "snapshot", "screen": "a SECRET"},
    {"type": "term", "data": " and a SECRET"},
    {"type": "analysis", "formatted": "the SECRET"},
    {"type": "http_req", "_channel": "http", "url": "/SECRET"},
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
        if "at_once" in step:
            frames = [_frame(count + at, *frame) for at, frame in enumerate(step["at_once"])]
            count += len(frames)
            senders = [asyncio.create_task(to_all([frame])) for frame in frames]
            for _ in range(10):
                await asyncio.sleep(0)
            browsers[step["then_reads"]].reads(None)
            await asyncio.gather(*senders)
            await _settled()
        elif "send" in step:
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


async def _blocked_close(code: int, reason: str) -> list[Any]:
    """A transport may stop accepting writes even before the close frame."""
    browser = _Browser("blocked")
    attempted: list[Any] = []

    async def send(message: dict[str, Any]) -> None:
        if message["type"] == "websocket.close":
            attempted.extend([message["code"], message["reason"]])
            await asyncio.Event().wait()

    async def unused() -> None:
        raise AssertionError("closing must not request a screen")

    outbox = BrowserOutbox(
        WebSocket(browser.scope, browser.receive, send),
        SessionPace(),
        idle_limit_s=IDLE_S,
        last_screen=unused,
        ask_for_screen=unused,
    )
    try:
        await outbox.socket.accept()
        async with asyncio.timeout(5):
            await outbox.socket.close(code, reason)
    finally:
        await outbox.stop()
    assert attempted == [code, reason]
    return attempted


async def corpus() -> dict[str, Any]:
    return {
        "blocked_close": [await _blocked_close(1000, "bye"), await _blocked_close(4410, "revoked")],
        "connecting": [await _connecting(*row) for row in CONNECTING],
        "connecting_policy": [
            await _connecting_policy(role, fails, frames)
            for role, fails, frames in (
                ("viewer", False, SECRETS),
                ("admin", False, SECRETS),
                ("viewer", True, SECRETS),
                ("viewer", True, SECRETS[3:]),
            )
        ],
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
