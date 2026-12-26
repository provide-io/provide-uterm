#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who names a prompt to type at has nothing typed anywhere else.

Keys that were typed cannot be taken back, so the screen is looked at first.
"""

from __future__ import annotations

import asyncio
from typing import Any

import pytest
from cf_session_doubles import Edge, Socket, signed_in

LOGIN = {"type": "snapshot", "screen": "host\nLogin: ", "ts": 5.0, "prompt_detected": {"prompt_id": "login"}}
SHELL = {"type": "snapshot", "screen": "$ ", "ts": 6.0, "prompt_detected": {"prompt_id": "shell"}}
SOON = {"timeout_ms": 100, "poll_interval_ms": 50}


class Typist:
    """Somebody who has the hijack of a session."""

    def __init__(self) -> None:
        self.edge = Edge()
        self.worker = Socket()
        self.lease: dict[str, Any] = {}

    async def start(self, screen: dict[str, Any] | None) -> Typist:
        self.worker = await self.edge.worker()
        if screen is not None:
            await self.edge.say(self.worker, screen)
        _, self.lease = await self.ask("acquire", {})
        self.worker.take()
        return self

    async def ask(self, what: str, body: dict[str, Any]) -> tuple[int, Any]:
        path = f"/worker/s1/hijack/{what}"
        return await self.edge.ask(path, method="POST", body=body, headers=signed_in())

    async def type(self, **guard: Any) -> tuple[int, Any]:
        return await self.ask(f"{self.lease['hijack_id']}/send", {"keys": "root", **guard})

    @property
    def typed(self) -> list[str]:
        return [frame["data"] for frame in self.worker.take() if frame["type"] == "data"]


@pytest.mark.parametrize(
    "guard",
    [
        {"expect_prompt_id": "login"},
        {"expect_regex": r"^login:\s*$"},
        {"expect_prompt_id": "login", "expect_regex": "h"},
    ],
)
async def test_typed_if_the_prompt_is_there(guard: dict[str, str]) -> None:
    typist = await Typist().start(LOGIN)
    status, answer = await typist.type(**guard)
    assert (status, answer["sent"], answer["matched_prompt_id"]) == (200, "root", "login")
    assert typist.typed == ["root"]


@pytest.mark.parametrize("screen", [None, SHELL])
@pytest.mark.parametrize("guard", [{"expect_prompt_id": "login"}, {"expect_regex": "login"}])
async def test_not_typed_if_it_does_not_come(screen: dict[str, Any] | None, guard: dict[str, str]) -> None:
    typist = await Typist().start(screen)
    status, answer = await typist.type(**guard, **SOON)
    assert status == 409
    assert answer == {
        "error": "prompt_guard_not_satisfied",
        "current_prompt_id": None if screen is None else "shell",
    }
    # The worker was asked for the screen meanwhile, and nothing else.
    assert {frame["type"] for frame in typist.worker.take()} == {"snapshot_req"}


async def test_typed_once_it_comes() -> None:
    typist = await Typist().start(SHELL)
    typing = asyncio.create_task(typist.type(expect_prompt_id="login", poll_interval_ms=50))
    await asyncio.sleep(0.06)
    assert typist.typed == []
    await typist.edge.say(typist.worker, LOGIN)
    assert (await typing)[0] == 200
    assert typist.typed == ["root"]


async def test_not_typed_if_the_hijack_ended_meanwhile() -> None:
    typist = await Typist().start(SHELL)
    typing = asyncio.create_task(typist.type(expect_prompt_id="login", poll_interval_ms=50))
    await asyncio.sleep(0.06)
    await typist.ask(f"{typist.lease['hijack_id']}/release", {})
    await typist.edge.say(typist.worker, LOGIN)
    assert await typing == (403, {"error": "not_hijack_owner"})
    assert typist.typed == []


async def test_nobody_waits_who_may_not_type() -> None:
    typist = await Typist().start(SHELL)
    await typist.ask(f"{typist.lease['hijack_id']}/release", {})
    typist.worker.take()
    assert (await typist.type(expect_prompt_id="login"))[0] == 403
    assert typist.worker.take() == []


async def test_without_a_prompt_named_typed_at_once() -> None:
    typist = await Typist().start(SHELL)
    status, answer = await typist.type()
    assert (status, answer["matched_prompt_id"]) == (200, "shell")
    assert typist.typed == ["root"]


@pytest.mark.parametrize("prompt", ["(login|password): ", ".*login.*", r"^\w+: *$"])
async def test_what_people_wait_for_can_be_said(prompt: str) -> None:
    typist = await Typist().start(LOGIN)
    assert (await typist.type(expect_regex=prompt))[0] == 200
    assert typist.typed == ["root"]


@pytest.mark.parametrize("prompt", ["(a|a)" * 26 + "b", "(a{1,9}){9}b", "(a+)+b", ".*.*.*b"])
async def test_what_would_keep_the_object_busy_can_not(prompt: str) -> None:
    typist = await Typist().start({"type": "snapshot", "screen": "a" * 60, "ts": 5.0})
    status, answer = await typist.type(expect_regex=prompt)
    assert (status, answer) == (400, {"error": "unsafe expect_regex: may take too long"})
    assert typist.worker.take() == []


@pytest.mark.parametrize(("after", "status"), [(8185, 200), (8186, 409)])
async def test_a_prompt_is_looked_for_at_the_end_of_the_screen(after: int, status: int) -> None:
    typist = await Typist().start({"type": "snapshot", "screen": "Login: " + "x" * after, "ts": 5.0})
    assert (await typist.type(expect_regex="login: ", **SOON))[0] == status
