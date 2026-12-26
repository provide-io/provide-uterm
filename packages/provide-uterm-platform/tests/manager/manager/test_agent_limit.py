#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``max_agents`` holds however an agent is started."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.manager._monitor import _handle_desired_state
from provide.uterm.manager.mcp_tools import register_manager_tools

if TYPE_CHECKING:
    from collections.abc import Callable

MOST = 2
JSON = {"content-type": "application/json"}


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of(max_agents=MOST)


def _tools(fleet: Any) -> dict[str, Any]:
    tools: dict[str, Any] = {}

    class App:
        def tool(self) -> Any:
            return lambda function: tools.setdefault(function.__name__, function)

    register_manager_tools(App(), manager=fleet.manager)
    return tools


async def test_a_batch_that_is_too_large_is_refused_as_a_whole(fleet: Any) -> None:
    fleet.manager.desired_agents = 1
    answer = await fleet.ask("POST", "/swarm/spawn-batch", json={"config_paths": [fleet.config()] * (MOST + 1)})
    assert (answer.status_code, answer.json()) == (422, {"error": "config_paths must not exceed max agents (2)"})
    assert (fleet.manager.agents, fleet.manager.desired_agents) == ({}, 1)


async def test_a_batch_may_be_as_large_as_the_fleet(fleet: Any) -> None:
    answer = await fleet.ask(
        "POST", "/swarm/spawn-batch", json={"config_paths": [fleet.config()] * MOST, "group_size": 9}
    )
    assert (answer.status_code, answer.json()["desired_agents"]) == (200, MOST)
    await asyncio.gather(*fleet.pm._spawn_tasks)
    assert fleet.states() == {"agent_000": "running", "agent_001": "running"}


async def test_of_a_batch_those_are_started_there_is_room_for(fleet: Any) -> None:
    await fleet.manager.spawn_agent(fleet.config(), "mine")
    assert await fleet.pm.spawn_swarm([fleet.config()] * MOST) == ["agent_000"]
    assert fleet.states() == {"mine": "running", "agent_000": "running"}


async def test_nobody_is_queued_where_there_is_no_room(fleet: Any) -> None:
    for name in ("one", "two"):
        await fleet.manager.spawn_agent(fleet.config(), name)
    assert await fleet.pm.spawn_swarm([fleet.config()]) == []
    assert fleet.states() == {"one": "running", "two": "running"}


async def test_room_that_is_made_meanwhile_is_used(fleet: Any, next_group: asyncio.Event) -> None:
    await fleet.manager.spawn_agent(fleet.config(), "mine")
    batch = asyncio.create_task(fleet.pm.spawn_swarm([fleet.config()] * MOST, group_size=1, group_delay=60))
    while len(fleet.started) < 2:
        await asyncio.sleep(0)
    assert (await fleet.ask("DELETE", "/agent/mine")).status_code == 200
    assert (await fleet.ask("DELETE", "/agent/mine")).status_code == 200
    next_group.set()
    assert await batch == ["agent_000", "agent_001"]


@pytest.mark.parametrize("count", [MOST + 1, 10**9])
async def test_no_more_agents_can_be_wanted(fleet: Any, count: int) -> None:
    answer = await fleet.ask("POST", "/swarm/desired", json={"count": count})
    assert (answer.status_code, answer.json()) == (400, {"error": "count must be <= max agents (2)"})
    assert fleet.manager.desired_agents == 0
    assert (await fleet.ask("POST", "/swarm/desired", json={"count": MOST})).json() == {"desired_agents": MOST}


async def test_infinitely_many_is_no_number_of_agents(fleet: Any) -> None:
    answer = await fleet.ask("POST", "/swarm/desired", content='{"count": 1e999}', headers=JSON)
    assert (answer.status_code, answer.json()) == (400, {"error": "count must be an integer"})


async def test_the_monitor_stops_at_the_limit(fleet: Any) -> None:
    fleet.pm._last_spawn_config = fleet.config()
    fleet.manager.desired_agents = 50
    await _handle_desired_state(fleet.pm)
    await asyncio.gather(*fleet.pm._spawn_tasks)
    assert fleet.states() == {"agent_000": "running", "agent_001": "running"}


async def test_agents_that_are_being_started_are_counted(fleet: Any) -> None:
    config = fleet.config()
    starts = [fleet.manager.spawn_agent(config, name) for name in ("a", "b", "c")]
    ended = await asyncio.gather(*starts, return_exceptions=True)
    assert [str(one) for one in ended] == ["a", "b", "Max agents (2) reached"]
    assert sorted(fleet.states()) == ["a", "b"]


async def test_a_known_agent_is_started_in_a_full_fleet(fleet: Any) -> None:
    config = fleet.config()
    for name in ("a", "b"):
        await fleet.manager.spawn_agent(config, name)
    await fleet.manager.kill_agent("a")
    assert await fleet.manager.spawn_agent(config, "a") == "a"
    assert fleet.states() == {"a": "running", "b": "running"}


async def test_the_tools_of_this_process_know_the_limit_too(fleet: Any) -> None:
    tools = _tools(fleet)
    config = fleet.config()
    refused = {"error": "config_paths must not exceed max agents (2)"}
    assert await tools["swarm_spawn_batch"]([config] * (MOST + 1)) == refused
    assert await tools["swarm_set_desired"](MOST + 1) == {"error": "count must be <= max agents (2)"}
    assert await tools["swarm_set_desired"](-1) == {"error": "count must be >= 0"}
    assert (fleet.manager.agents, fleet.manager.desired_agents) == ({}, 0)
    assert await tools["swarm_set_desired"](MOST) == {"desired_agents": MOST}


@pytest.mark.parametrize(("saved", "wanted"), [(50, MOST), (-3, 0), (1, 1), (None, 0)])
async def test_a_saved_fleet_is_held_to_the_limit(fleet: Any, saved: int | None, wanted: int) -> None:
    fleet.manager._write_state({"desired_agents": saved})
    fleet.manager._load_state()
    assert fleet.manager.desired_agents == wanted
