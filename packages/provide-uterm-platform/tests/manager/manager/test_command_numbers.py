#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Each command for an agent has a number of its own."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

import pytest

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of()


async def test_the_number_of_a_command_never_comes_back(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    """A worker still says which command it has, and would never be given one with the number of that."""
    monkeypatch.setattr("provide.uterm.manager.routes.spawn.RESTART_POLL_S", 0.01)
    await fleet.manager.spawn_agent(fleet.config(), "a")

    async def queue(action: str, **more: Any) -> tuple[int, int | None]:
        said = (await fleet.ask("POST", f"/agent/a/{action}", **more)).json()["result"]["queued_command"]
        return said["seq"], said["replaces"]

    async def report(**said: Any) -> int | None:
        answer = (await fleet.ask("POST", "/agent/a/status", json=said)).json()
        return answer.get("manager_command", {}).get("seq")

    assert await queue("set-goal", params={"goal": "x"}) == (1, None)
    assert await report() == 1
    assert await report(last_manager_command_seq=1) is None
    assert await queue("pause") == (2, None)
    assert await report(last_manager_command_seq=1) == 2
    assert (await fleet.ask("POST", "/agent/a/cancel-command")).json()["result"]["cancelled"] is True
    assert await queue("resume") == (3, None)
    assert await queue("restart") == (4, 3)
    await report(state="completed")
    await asyncio.gather(*fleet.manager._background_tasks)
    assert fleet.states() == {"a": "running"}
    assert await queue("pause") == (5, None)
    history = [
        (row["seq"], row["status"], row["replaced_by"]) for row in fleet.manager.agents["a"].manager_command_history
    ]
    assert history == [
        (1, "acknowledged", None),
        (2, "cancelled", None),
        (3, "replaced", 4),
        (4, "queued", None),
        (5, "queued", None),
    ]


async def test_what_is_no_number_does_not_count(fleet: Any) -> None:
    """The state is read from a file."""
    await fleet.manager.spawn_agent(fleet.config(), "a")
    agent = fleet.manager.agents["a"]
    agent.manager_command_history = [{"seq": 4}, {"seq": None}, {}]
    said = (await fleet.ask("POST", "/agent/a/pause")).json()
    assert said["result"]["queued_command"]["seq"] == 5
