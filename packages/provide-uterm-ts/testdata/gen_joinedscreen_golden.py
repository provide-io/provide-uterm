#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-server
"""Generate the differential golden corpus for the screen of whoever joins a session.

What a server has stored is the last snapshot of the worker, which may be hours old.
So it asks the worker itself, `{"type": "snapshot_req", "req_id": "join:..."}`, and
shows the answer, a snapshot with the same `req_id`, to those who wait for one: to
nobody else, and without storing it or making an event of it.

Each scenario is a session with a worker that is connected, whose first question (the
one for everybody) was answered with `first`, and with steps, one after the other:

- `joins`: a browser of that name connects; an admin, as all of them are. `shown` is
  what it is sent behind the hello, the state of the hijack and who is there.
- `hijacks`: that browser takes the hijack.
- `leaves`: that browser disconnects.
- `output`: the worker sends this terminal output.
- `screen`: the worker sends a snapshot of this. `answers` says to which question: a
  number counts those that the worker was asked with `join:`, from 0; a text is sent as
  the `req_id` as it is; without it there is none.
- `worker_again`: another connection takes the place of the worker's, and does not
  answer the question for everybody.
- `seconds`: so much time goes by.

And what came of it: `asked`, how often the worker was asked with `join:` in this step
(each time with another id); `shown`, what each browser was sent of snapshots
(`["snapshot", screen]`) and output (`["term", data]`), whoever was sent none left out;
`last`, the screen that is stored; `events`, how many events the session has had. No
frame that a browser is sent has a `req_id`.

`lost_after_s` is how long a question may be out before the next who joins asks again.

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_joinedscreen_golden.py
"""

from __future__ import annotations

import json
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

from fastapi import FastAPI
from fastapi.testclient import TestClient
from provide.uterm.client import connect_test_ws

from provide.uterm.bridge.contracts import SCREEN_QUESTION_LOST_S
from provide.uterm.server.bridge.hub import TermHub, screen_for_one

OUT = Path(__file__).with_name("joinedscreen_golden.json")

FIRST = "first"
_ID = "w1"
_WORKER = f"/ws/worker/{_ID}/term"
_BROWSER = f"/ws/browser/{_ID}/term"
#: What the worker sends last in a step, so that it is known what each browser was sent.
_MARK = "\x07mark"

SCENARIOS: list[tuple[str, list[dict[str, Any]]]] = [
    ("the stored screen is old", [{"joins": "a"}, {"screen": "present", "answers": 0}, {"output": "more"}]),
    (
        "during the hijack of somebody else",
        [
            {"joins": "holder"},
            {"screen": "first", "answers": 0},
            {"hijacks": "holder"},
            {"joins": "a"},
            {"screen": "present", "answers": 1},
            {"screen": "for everybody"},
        ],
    ),
    (
        "output on the way to the answer",
        [{"joins": "here"}, {"joins": "a"}, {"output": "x"}, {"screen": "with x", "answers": 0}, {"output": "y"}],
    ),
    (
        "many at once",
        [
            {"joins": "a"},
            {"joins": "b"},
            {"joins": "c"},
            {"screen": "present", "answers": 0},
            {"joins": "d"},
            {"screen": "later", "answers": 1},
        ],
    ),
    (
        "a question that is lost",
        [
            {"joins": "a"},
            {"seconds": 4.5},
            {"joins": "b"},
            {"seconds": 0.5},
            {"joins": "c"},
            {"screen": "present", "answers": 0},
            {"screen": "again", "answers": 1},
        ],
    ),
    (
        "whoever asked left again",
        [{"joins": "a"}, {"leaves": "a"}, {"joins": "b"}, {"screen": "present", "answers": 0}],
    ),
    ("nobody waits any more", [{"joins": "a"}, {"leaves": "a"}, {"screen": "present", "answers": 0}]),
    (
        "a worker that does not say what it answers",
        [{"joins": "here"}, {"screen": "x", "answers": 0}, {"joins": "a"}, {"screen": "present"}],
    ),
    (
        "ids of other questions",
        [
            {"joins": "a"},
            {"screen": "1", "answers": "r1"},
            {"screen": "2", "answers": ""},
            {"screen": "3", "answers": "Join:x"},
            {"screen": "4", "answers": "join:"},
            {"screen": "5", "answers": 0},
        ],
    ),
    (
        "another worker",
        [{"joins": "a"}, {"worker_again": True}, {"joins": "b"}, {"screen": "present", "answers": 1}],
    ),
]


class _Session:
    """One session, its worker and its browsers, over the real routes."""

    def __init__(self, client: TestClient, hub: TermHub) -> None:
        self.client = client
        self.hub = hub
        self.now = 1000.0
        self.marks = 0
        self.browsers: dict[str, Any] = {}
        self.questions: list[str] = []
        self.open: dict[str, Any] = {}
        self.worker = self._open("worker", client.websocket_connect(_WORKER))
        self._hear_worker()
        self._say({"type": "snapshot", "screen": FIRST})
        self._pass(self.hub.request_analysis)
        self._asked()

    def _open(self, name: str, socket: Any) -> Any:
        self.open[name] = socket
        return socket.__enter__()

    def close(self) -> None:
        for socket in self.open.values():
            socket.__exit__(None, None, None)

    def _pass(self, call: Any, *args: Any) -> None:
        portal = self.client.portal
        assert portal is not None
        portal.call(call, _ID, *args)

    def _say(self, frame: dict[str, Any]) -> None:
        text = json.dumps(frame, ensure_ascii=False)
        self.worker.send_text(f"\x10\x02{len(text.encode()):08x}:{text}")

    def _hear_worker(self) -> dict[str, Any]:
        text = self.worker.receive_text()
        assert text.startswith("\x10\x02")
        frame: dict[str, Any] = json.loads(text[11:])
        return frame

    def _asked(self) -> int:
        """How often the worker was asked for somebody, up to a question that is no matter here."""
        before = len(self.questions)
        while (frame := self._hear_worker())["type"] != "analyze_req":
            if frame["type"] == "snapshot_req" and frame["req_id"].startswith("join:"):
                assert frame["req_id"] not in self.questions
                self.questions.append(frame["req_id"])
        return len(self.questions) - before

    def _shown(self, browser: Any) -> list[list[str]]:
        shown = []
        while (frame := browser.receive_json()).get("data") != _MARK:
            assert "req_id" not in frame
            if frame["type"] == "snapshot":
                shown.append(["snapshot", frame["screen"]])
            elif frame["type"] == "term":
                shown.append(["term", frame["data"]])
        return shown

    def step(self, step: dict[str, Any]) -> dict[str, Any]:
        if "joins" in step:
            browser = self._open(step["joins"], connect_test_ws(self.client, _BROWSER))
            assert browser.receive_json()["type"] == "hello"
            self.browsers[step["joins"]] = browser
        elif "hijacks" in step:
            self.browsers[step["hijacks"]].send_json({"type": "hijack_request"})
            while self._hear_worker()["type"] != "control":
                pass
        elif "leaves" in step:
            del self.browsers[step["leaves"]]
            self.open.pop(step["leaves"]).__exit__(None, None, None)
        elif "output" in step:
            self.worker.send_text(step["output"])
        elif "screen" in step:
            answers = step.get("answers")
            named = self.questions[answers] if isinstance(answers, int) else answers
            self._say({"type": "snapshot", "screen": step["screen"], **({} if named is None else {"req_id": named})})
        elif "worker_again" in step:
            self.worker = self._open("second worker", self.client.websocket_connect(_WORKER))
            self._hear_worker()
        else:
            self.now += step["seconds"]
        self.worker.send_text(_MARK)
        self.marks += 1
        shown = {name: self._shown(browser) for name, browser in self.browsers.items()}
        self._pass(self.hub.request_analysis)
        state = self.hub.registry.require(_ID)
        assert state.last_snapshot is not None
        deadline = time.monotonic() + 10
        while sum(event["type"] == "term" and event["data"]["data"] == _MARK for event in state.events) < self.marks:
            assert time.monotonic() < deadline
            time.sleep(0.001)
        return {
            **step,
            "asked": self._asked(),
            "shown": {name: frames for name, frames in shown.items() if frames},
            "last": state.last_snapshot["screen"],
            "events": sum(event["type"] in {"term", "snapshot"} for event in state.events) - self.marks,
        }


def _scenario(name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    hub = TermHub(resolve_browser_role=lambda _ws, _id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router())
    with TestClient(app) as client:
        session = _Session(client, hub)
        clock = SimpleNamespace(monotonic=lambda: session.now, time=lambda: 1.0)
        with patch.object(screen_for_one, "time", clock):
            try:
                return {"name": name, "steps": [session.step(step) for step in steps]}
            finally:
                session.close()


def main() -> int:
    """Write the golden corpus and report what it covers."""
    corpus = {
        "first": FIRST,
        "lost_after_s": SCREEN_QUESTION_LOST_S,
        "scenarios": [_scenario(*scenario) for scenario in SCENARIOS],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(SCENARIOS)} scenarios)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
