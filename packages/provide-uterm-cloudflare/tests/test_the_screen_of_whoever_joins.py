#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever joins is shown the present screen, and nobody else notices.

The corpus is what the hosted server does. Its generator says what each part is.
"""

from __future__ import annotations

import json
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Socket, bearer, for_everybody
from provide.uterm.cloudflare.do.session_runtime import io

from provide.uterm.bridge.contracts import SCREEN_QUESTION_LOST_S

TESTDATA = Path(__file__).parents[2] / "provide-uterm-ts" / "testdata"
GOLDEN: dict[str, Any] = json.loads((TESTDATA / "joinedscreen_golden.json").read_text("utf-8"))
FIRST = {"type": "snapshot", "screen": GOLDEN["first"]}


class Session:
    """A session, its worker, and its browsers by name."""

    def __init__(self) -> None:
        self.edge = Edge("s1", for_everybody())
        self.browsers: dict[str, Socket] = {}
        self.questions: list[str] = []
        self.now = 1000.0
        self.worker: Socket

    @classmethod
    async def begin(cls) -> Session:
        session = cls()
        session.worker = await session.edge.arriving_worker()
        (for_all,) = [frame for frame in session.worker.take() if frame["type"] == "snapshot_req"]
        assert not for_all["req_id"].startswith("join:")
        await session.edge.say(session.worker, {**FIRST, "req_id": for_all["req_id"]})
        return session

    async def take(self, step: dict[str, Any]) -> None:
        if "joins" in step:
            self.browsers[step["joins"]] = await self.edge.arriving_browser(subject=step["joins"])
        elif "hijacks" in step:
            await self.edge.say(self.browsers[step["hijacks"]], {"type": "hijack_request"})
        elif "leaves" in step:
            await self.edge.hang_up(self.browsers.pop(step["leaves"]))
        elif "output" in step:
            await self.edge.runtime.webSocketMessage(self.worker, step["output"])
        elif "screen" in step:
            answers = step.get("answers")
            named = self.questions[answers] if isinstance(answers, int) else answers
            frame = {"type": "snapshot", "screen": step["screen"]}
            await self.edge.say(self.worker, frame if named is None else {**frame, "req_id": named})
        elif "worker_again" in step:
            self.worker = await self.edge.arriving_worker()
        else:
            self.now += step["seconds"]

    def asked(self) -> int:
        fresh = [frame["req_id"] for frame in self.worker.take() if frame["type"] == "snapshot_req"]
        fresh = [question for question in fresh if question.startswith("join:")]
        assert not set(fresh) & set(self.questions)
        self.questions += fresh
        return len(fresh)

    def shown(self) -> dict[str, list[list[str]]]:
        shown = {}
        for name, browser in self.browsers.items():
            frames = browser.take()
            assert not any("req_id" in frame for frame in frames)
            shown[name] = [
                ["term", frame["data"]] if frame["type"] == "data" else ["snapshot", frame["screen"]]
                for frame in frames
                if frame["type"] in {"snapshot", "data"}
            ]
        return {name: frames for name, frames in shown.items() if frames}

    def events(self) -> int:
        events = self.edge.runtime.store.list_events_since("s1", 0)
        return sum(event["type"] in {"term", "snapshot"} for event in events)


def test_the_question_is_lost_after_as_long_as_in_the_corpus() -> None:
    assert GOLDEN["lost_after_s"] == SCREEN_QUESTION_LOST_S


@pytest.mark.parametrize("scenario", GOLDEN["scenarios"], ids=lambda scenario: scenario["name"])
async def test_it_is_as_on_the_hosted_server(scenario: dict[str, Any]) -> None:
    session = await Session.begin()
    clock = SimpleNamespace(monotonic=lambda: session.now, time=time.time)
    with patch.object(io, "time", clock):
        for step in scenario["steps"]:
            await session.take(step)
            screen = session.edge.runtime.last_snapshot
            assert screen is not None
            assert {
                "asked": session.asked(),
                "shown": session.shown(),
                "last": screen["screen"],
                "events": session.events(),
            } == {key: step[key] for key in ("asked", "shown", "last", "events")}, step


async def test_the_answer_is_not_what_the_session_wakes_up_with() -> None:
    session = await Session.begin()
    await session.edge.arriving_browser()
    session.asked()
    await session.edge.say(session.worker, {"type": "snapshot", "screen": "present", "req_id": session.questions[0]})
    session.edge.wake()
    late = await session.edge.arriving_browser(subject="late")
    assert [frame["screen"] for frame in late.take() if frame["type"] == "snapshot"] == [GOLDEN["first"]]


async def test_what_is_put_away_does_not_say_which_question_it_answers() -> None:
    session = await Session.begin()
    assert set(session.edge.runtime.last_snapshot or {}) == {"type", "screen", "ts"}


async def test_the_agent_of_a_tunnel_is_asked_nothing() -> None:
    edge = Edge("s1", for_everybody())
    agent = await edge.join("/tunnel/s1", bearer(WORKER_BEARER))
    agent.sent.clear()
    await edge.arriving_browser()
    assert agent.sent == []


async def test_who_comes_before_the_worker_is_shown_what_that_answers_to_all() -> None:
    edge = Edge("s1", for_everybody())
    early = await edge.arriving_browser()
    early.take()
    worker = await edge.arriving_worker()
    questions = [frame["req_id"] for frame in worker.take() if frame["type"] == "snapshot_req"]
    assert len(questions) == 1
    await edge.say(worker, {**FIRST, "req_id": questions[0]})
    assert [frame["screen"] for frame in early.take() if frame["type"] == "snapshot"] == [GOLDEN["first"]]


async def test_a_browser_that_is_gone_ends_nothing() -> None:
    session = await Session.begin()
    first, second = (
        await session.edge.arriving_browser(subject="one"),
        await session.edge.arriving_browser(subject="two"),
    )
    second.take()
    session.asked()
    first.fails = True
    await session.edge.say(session.worker, {"type": "snapshot", "screen": "present", "req_id": session.questions[0]})
    assert [frame["screen"] for frame in second.take()] == ["present"]
