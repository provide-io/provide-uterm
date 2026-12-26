#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""No agent is left queued that nobody is going to start."""

from __future__ import annotations

import asyncio
import json
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.manager._monitor import _handle_desired_state, _handle_stale_queued

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
def fleet(fleet_of: Callable[..., Any], next_group: asyncio.Event) -> Any:
    fleet = fleet_of()
    fleet.next_group = next_group
    return fleet


async def _begin(fleet: Any, count: int) -> None:
    """Begin a batch of which one agent is started, and the others stay queued."""
    body = {"config_paths": [fleet.config()] * count, "group_delay": 60}
    assert (await fleet.ask("POST", "/swarm/spawn-batch", json=body)).status_code == 200
    while "running" not in fleet.states().values():
        await asyncio.sleep(0)


async def test_what_is_left_of_a_cancelled_batch_is_stopped(fleet: Any) -> None:
    await _begin(fleet, 3)
    told: list[str] = []
    fleet.manager.websocket_clients.add(type("Page", (), {"send_text": lambda _self, text: _note(told, text)})())
    assert (await fleet.ask("POST", "/swarm/kill-all")).json() == {"killed": ["agent_000"], "count": 1}
    assert fleet.states() == dict.fromkeys(["agent_000", "agent_001", "agent_002"], "stopped")
    left = fleet.manager.agents["agent_001"]
    assert (left.exit_reason, left.stopped_at is not None) == ("launch_cancelled", True)
    assert fleet.manager.agents["agent_000"].exit_reason is None
    # Before the first is ended, which may take its time.
    assert [agent["state"] for agent in json.loads(told[0])["agents"]] == ["running", "stopped", "stopped"]


async def _note(told: list[str], text: str) -> None:
    told.append(text)


async def test_nobody_starts_them_later(fleet: Any) -> None:
    await _begin(fleet, 2)
    await fleet.manager.cancel_spawn()
    fleet.pm._queued_launch_delay = 0
    for _ in range(2):
        _handle_stale_queued(fleet.pm)
    await asyncio.gather(*fleet.pm._spawn_tasks)
    assert (len(fleet.started), fleet.states()["agent_001"]) == (1, "stopped")


async def test_a_batch_takes_the_place_of_the_one_before(fleet: Any) -> None:
    await _begin(fleet, 2)
    await _begin(fleet, 1)
    await asyncio.gather(*fleet.pm._spawn_tasks)
    assert fleet.states() == {"agent_000": "running", "agent_001": "stopped", "agent_002": "running"}


async def test_an_agent_the_monitor_has_queued_is_stopped_too(fleet: Any) -> None:
    """Its launch is cancelled before it has begun."""
    fleet.pm._last_spawn_config = fleet.config()
    fleet.manager.desired_agents = 1
    await _handle_desired_state(fleet.pm)
    assert fleet.states() == {"agent_000": "queued"}
    await fleet.manager.cancel_spawn()
    assert (fleet.states(), fleet.started) == ({"agent_000": "stopped"}, [])


async def test_a_worker_that_says_it_is_queued_is_left_alone(fleet: Any) -> None:
    await fleet.ask("POST", "/agent/remote/register", json={"state": "queued", "pid": 7})
    await fleet.ask("POST", "/agent/other/register", json={"state": "queued"})
    assert await fleet.manager.cancel_spawn() is False
    assert fleet.states() == {"remote": "queued", "other": "queued"}


async def test_one_that_was_removed_meanwhile_is_not_started(fleet: Any) -> None:
    batch = asyncio.create_task(fleet.pm.spawn_swarm([fleet.config()] * 3, group_size=1, group_delay=60))
    while not fleet.started:
        await asyncio.sleep(0)
    assert (await fleet.ask("DELETE", "/agent/agent_001")).json()["result"]["removed"] == "agent_001"
    fleet.next_group.set()
    assert await batch == ["agent_000", "agent_002"]
    assert fleet.states() == {"agent_000": "running", "agent_002": "running"}


async def test_one_that_does_not_start_holds_up_no_other(fleet: Any) -> None:
    missing = str(fleet.directory / "configs" / "missing.yaml")
    assert await fleet.pm.spawn_swarm([missing, fleet.config()]) == ["agent_001"]
    failed = fleet.manager.agents["agent_000"]
    assert (failed.state, failed.exit_reason) == ("error", "launch_failed")
    assert failed.error_message == f"Launch failed: Config not found: {missing}"
    assert failed.stopped_at is not None
    assert fleet.states()["agent_001"] == "running"


async def test_the_others_of_its_group_are_started_all_the_same(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    async def remove_the_first() -> None:
        fleet.manager.agents.pop("agent_000", None)

    monkeypatch.setattr(fleet.manager, "broadcast_status", remove_the_first)
    assert await fleet.pm.spawn_swarm([fleet.config()] * 3) == ["agent_001", "agent_002"]


async def test_one_that_somebody_else_has_started_is_no_failure_of_the_batch(fleet: Any) -> None:
    await fleet.manager.spawn_agent(fleet.config(), "a")
    fleet.pm._never_started("a", state="error")
    fleet.pm._never_started("gone", state="error")
    agent = fleet.manager.agents["a"]
    assert (fleet.states(), agent.stopped_at) == ({"a": "running"}, None)
