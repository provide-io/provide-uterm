#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser comes back with a token only if it was given to whoever has it now."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, Socket, request, signed_in
from provide.uterm.cloudflare.auth.resume_token import is_resume_token_of, resume_token_for
from provide.uterm.cloudflare.auth.visitor import NOBODY, Link, Visitor

from provide.uterm.server.bridge.identity import Principal
from provide.uterm.tunnel.token_hash import hash_token

TESTDATA = Path(__file__).parents[2] / "provide-uterm-ts" / "testdata"
RIGHTS: dict[str, Any] = json.loads((TESTDATA / "resumerights_golden.json").read_text("utf-8"))
TOKENS: list[dict[str, Any]] = json.loads((TESTDATA / "cfresumetoken_golden.json").read_text("utf-8"))["tokens"]


def _is_here(scenario: dict[str, Any]) -> bool:
    """One object is one session here, and one that was deleted does not come again."""
    return all(step["do"] != "recreate" and step.get("session", "s1") == "s1" for step in scenario["steps"])


SCENARIOS = [row for row in RIGHTS["scenarios"] + RIGHTS["restarts"] if _is_here(row)]


def _visitor(who: dict[str, str]) -> Visitor:
    return Visitor(
        principal=Principal(
            who["subject"],
            tenant_id=who.get("tenant"),
            claims={"iss": who["issuer"]} if "issuer" in who else {},
        )
        if "subject" in who
        else None,
        link=Link("admin", hash_token(who["link"])) if "link" in who else None,
    )


@pytest.mark.parametrize("row", RIGHTS["holders"], ids=lambda row: f"{row['had']} by {row['shows']}")
def test_a_token_is_for_whom_it_was_given_to(row: dict[str, Any]) -> None:
    assert is_resume_token_of(resume_token_for(_visitor(row["had"])), _visitor(row["shows"])) is row["same"]


@pytest.mark.parametrize("row", TOKENS, ids=lambda row: row["name"])
def test_a_token_is_written_as_the_other_worker_reads_it(row: dict[str, Any]) -> None:
    visitor = Visitor.read(row["visitor"])
    assert is_resume_token_of(row["token"], visitor)
    assert not is_resume_token_of("A" + row["token"], visitor)


def test_a_token_is_another_each_time_and_says_nobodys_name() -> None:
    one, other = resume_token_for(NOBODY), resume_token_for(NOBODY)
    assert one != other
    assert re.fullmatch(r"[\w-]{43}\.[\w-]{43}", one)
    assert is_resume_token_of(one, NOBODY)
    assert not is_resume_token_of(f"{one.split('.')[0]}.{other.split('.')[1]}", NOBODY)
    assert not is_resume_token_of("without-a-mark", NOBODY)


class _Session:
    """The session of a scenario: its links, its worker, and who has which terminal."""

    def __init__(self) -> None:
        self.round = 0
        self.registry = Registry()
        self._register()
        self.edge = Edge(registry=self.registry)
        self.worker: Socket
        self.browsers: dict[str, Socket] = {}
        self.tokens: dict[str, Any] = {}

    def _register(self, **more: Any) -> None:
        kinds = {f"{kind}_token_hash": hash_token(f"{kind}-{self.round}") for kind in ("share", "control")}
        self.registry.say("s1", visibility="public", owner=None, **kinds, **more)

    async def begin(self, input_mode: str) -> None:
        self.worker = await self.edge.worker()
        await self.edge.say(self.worker, {"type": "worker_hello", "input_mode": input_mode})
        self.worker.take()

    async def do(self, step: dict[str, Any]) -> dict[str, Any] | None:
        """Do one step. @returns what the answer to a ``resume`` says, if there is one."""
        what, name = step["do"], step.get("browser", "")
        if what == "connect":
            headers = signed_in(step["role"], step["person"], step.get("tenant")) if step["person"] else {}
            if "link" in step:
                headers["cookie"] = f"uterm_tunnel_s1={step['link']}-{self.round}"
            self.browsers[name] = await self.edge.join("/ws/browser/s1/term", headers)
        elif what == "leave":
            self.browsers[name].close(1000, "")
            await self.edge.runtime.webSocketClose(self.browsers[name], 1000, "", True)
        elif what == "rotate":
            await self._rotate()
        elif what == "restart":
            self.edge.wake()
        else:
            asked = {"type": "resume"} if what == "resume" else {"type": f"hijack_{_ASKED.get(what, what)}"}
            if what == "resume":
                asked["token"] = self.tokens[step["token_of"]] if "token_of" in step else step["token"]
            await self.edge.say(self.browsers[name], asked)
        return self._answer(name) if name in self.browsers else None

    async def _rotate(self) -> None:
        self.round += 1
        self._register(credentials_at=4_000_000_000)
        told = request(
            "/_internal/tunnel-invite/s1/credentials",
            method="POST",
            body={"credentials_at": 4_000_000_000},
            headers={"X-Provide-Uterm-Internal": "worker-invite-redemption-v1"},
        )
        assert (await self.edge.runtime.fetch(told)).status == 200

    def _answer(self, name: str) -> dict[str, Any] | None:
        frames = self.browsers[name].take()
        hellos = [frame for frame in frames if frame["type"] == "hello"]
        if hellos:
            self.tokens[name] = hellos[-1]["resume_token"]
        if not hellos or not hellos[-1].get("resumed"):
            return None
        state = [frame for frame in frames if frame["type"] == "hijack_state"][-1]
        return {
            "role": hellos[-1]["role"],
            "can_hijack": hellos[-1]["can_hijack"],
            "hijacked": state["hijacked"],
            "hijacked_by_me": state["owner"] == "me",
        }


_ASKED = {"hijack": "request"}


@pytest.mark.parametrize("row", SCENARIOS, ids=lambda row: row["name"])
async def test_coming_back_is_as_in_the_reference(row: dict[str, Any]) -> None:
    session = _Session()
    await session.begin(row["input_mode"])
    for step in row["steps"]:
        answer = await session.do(step)
        orders = [frame["action"] for frame in session.worker.take() if frame["type"] == "control"]
        assert (step, answer, orders) == (step, step.get("answer"), step.get("worker", []))


async def test_whoever_shows_the_token_of_another_uses_it_up() -> None:
    session = _Session()
    await session.begin("hijack")
    ann = {"do": "connect", "browser": "ann", "person": "ann", "role": "admin"}
    for step in (
        ann,
        {"do": "hijack", "browser": "ann"},
        {"do": "leave", "browser": "ann"},
        {"do": "connect", "browser": "bob", "person": "bob", "role": "admin"},
    ):
        await session.do(step)
    session.worker.take()
    token = session.tokens["ann"]
    assert await session.do({"do": "resume", "browser": "bob", "token": token}) is None
    await session.do(ann)
    assert await session.do({"do": "resume", "browser": "ann", "token": token}) is None
    assert session.worker.take() == []
