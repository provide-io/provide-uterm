#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Agents that were ended stay ended."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.manager._monitor import _handle_desired_state
from provide.uterm.manager.routes.spawn import _respawn_after_restart_exit

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
async def fleet(fleet_of: Callable[..., Any]) -> Any:
    fleet = fleet_of()
    for name in ("a", "b"):
        await fleet.manager.spawn_agent(fleet.config(), name)
    fleet.manager.set_desired(2)
    fleet.started.clear()
    return fleet


@pytest.mark.parametrize(
    ("path", "answer", "left"),
    [
        ("/swarm/kill-all", {"killed": ["a", "b"], "count": 2}, {"a": "stopped", "b": "stopped"}),
        ("/swarm/clear", {"cleared": 2}, {}),
    ],
)
async def test_the_monitor_does_not_start_them_again(
    fleet: Any, path: str, answer: dict[str, Any], left: dict[str, str]
) -> None:
    said = await fleet.ask("POST", path)
    assert (said.status_code, said.json()) == (200, answer)
    assert (fleet.manager.desired_agents, fleet.manager.processes) == (0, {})
    await _handle_desired_state(fleet.pm)
    await asyncio.gather(*fleet.pm._spawn_tasks)
    assert (fleet.started, fleet.states()) == ([], left)


@pytest.mark.parametrize("path", ["/swarm/kill-all", "/swarm/clear"])
async def test_no_agent_is_wanted_while_they_are_being_ended(fleet: Any, path: str) -> None:
    """The monitor goes on meanwhile."""
    wanted: list[int] = []
    end = fleet.pm.kill_agent

    async def kill_agent(agent_id: str) -> None:
        wanted.append(fleet.manager.desired_agents)
        await end(agent_id)

    fleet.pm.kill_agent = kill_agent
    await fleet.ask("POST", path)
    assert wanted == [0, 0]


@pytest.mark.parametrize("how", ["/swarm/kill-all", "/swarm/clear", "DELETE"])
async def test_an_agent_that_was_to_restart_does_not(fleet: Any, how: str, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.manager.routes.spawn.RESTART_POLL_S", 0)
    assert (await fleet.ask("POST", "/agent/a/restart")).status_code == 200
    if how == "DELETE":
        assert (await fleet.ask("DELETE", "/agent/a")).json()["result"]["killed"] == "a"
    else:
        await fleet.ask("POST", how)
    for _ in range(100):
        await asyncio.sleep(0)
    assert fleet.started == []
    assert not fleet.manager._background_tasks


async def test_an_agent_that_ended_as_it_was_told_restarts(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.manager.routes.spawn.RESTART_POLL_S", 0)
    for _ in range(2):  # the second asks for what is under way already
        assert (await fleet.ask("POST", "/agent/a/restart")).status_code == 200
    assert len(fleet.manager._background_tasks) == 1
    fleet.manager.agents["a"].state = "completed"
    await asyncio.gather(*fleet.manager._background_tasks)
    assert [agent_id for agent_id, _ in fleet.started] == ["a"]
    assert (fleet.states()["a"], fleet.pm._restarting) == ("running", {})


async def test_a_restart_that_nobody_asked_for_waits_for_nobody(fleet: Any) -> None:
    fleet.manager.agents.pop("a")
    await _respawn_after_restart_exit(fleet.manager, "a", fleet.config(), poll_interval_s=0)
    assert fleet.started == []


async def test_one_that_is_killed_keeps_no_other_from_restarting(fleet: Any) -> None:
    for name in ("a", "b"):
        assert (await fleet.ask("POST", f"/agent/{name}/restart")).status_code == 200
    await fleet.pm.kill_agent("a")
    assert list(fleet.pm._restarting) == ["b"]
    fleet.pm.cancel_restarts()
    assert fleet.pm._restarting == {}
