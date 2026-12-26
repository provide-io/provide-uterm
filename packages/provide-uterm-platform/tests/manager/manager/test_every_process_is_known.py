#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""No worker runs that the manager does not know of, whatever happens while it starts."""

from __future__ import annotations

import asyncio
import threading
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock

import pytest

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of()


class Slow:
    """Has each process take until it is told to go on."""

    def __init__(self, fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
        self.begun, self.go_on = asyncio.Event(), threading.Event()
        loop, spawn = asyncio.get_running_loop(), fleet.pm._spawn_process

        def slowly(*args: Any) -> Any:
            loop.call_soon_threadsafe(self.begun.set)
            assert self.go_on.wait(10)
            return spawn(*args)

        monkeypatch.setattr(fleet.pm, "_spawn_process", slowly)


@pytest.fixture
async def slow(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> Slow:
    return Slow(fleet, monkeypatch)


async def _soon(work: Any, slow: Slow) -> Any:
    """What comes of *work*, the process that is being started being there a moment later."""
    task = asyncio.ensure_future(work)
    await asyncio.sleep(0.02)
    assert not task.done()
    slow.go_on.set()
    return await task


async def test_a_batch_that_is_cancelled_waits_for_what_it_is_starting(fleet: Any, slow: Slow) -> None:
    await fleet.manager.start_spawn_swarm([fleet.config()] * 2)
    await slow.begun.wait()
    assert await _soon(fleet.manager.cancel_spawn(), slow) is True
    assert list(fleet.manager.processes) == ["agent_000"]
    assert fleet.states()["agent_000"] == "running"
    assert len(fleet.started) == 1
    assert fleet.pm._starting == {}


async def test_kill_all_ends_what_somebody_else_is_starting(fleet: Any, slow: Slow) -> None:
    start = asyncio.create_task(fleet.manager.spawn_agent(fleet.config(), "a"))
    await slow.begun.wait()
    assert await _soon(fleet.manager.kill_all(), slow) == {"killed": ["a"], "count": 1}
    assert (await start, fleet.states(), fleet.manager.processes) == ("a", {"a": "stopped"}, {})


async def test_one_that_is_killed_is_waited_for(fleet: Any, slow: Slow) -> None:
    start = asyncio.create_task(fleet.manager.spawn_agent(fleet.config(), "a"))
    await slow.begun.wait()
    await _soon(fleet.pm.kill_agent("a"), slow)
    assert (await start, fleet.states(), fleet.manager.processes) == ("a", {"a": "stopped"}, {})


async def test_who_asked_for_a_start_may_go_away(fleet: Any, slow: Slow) -> None:
    start = asyncio.create_task(fleet.manager.spawn_agent(fleet.config(), "a"))
    await slow.begun.wait()
    start.cancel()
    with pytest.raises(asyncio.CancelledError):
        await start
    assert await _soon(fleet.manager.cancel_spawn(), slow) is False
    assert list(fleet.manager.processes) == ["a"]


@pytest.mark.parametrize("queued", [True, False])
async def test_an_agent_that_is_being_started_is_killed(fleet: Any, slow: Slow, queued: bool) -> None:
    if queued:
        await fleet.manager.start_spawn_swarm([fleet.config()])
    else:
        fleet.manager.agents["agent_000"] = fleet.manager._agent_status_class(agent_id="agent_000", state="stopped")
        asyncio.create_task(fleet.manager.spawn_agent(fleet.config(), "agent_000"))  # noqa: RUF006
    await slow.begun.wait()
    answer = await _soon(fleet.ask("DELETE", "/agent/agent_000"), slow)
    assert answer.json()["result"]["killed"] == "agent_000"
    assert (fleet.states(), fleet.manager.processes) == ({"agent_000": "stopped"}, {})


async def test_an_agent_that_runs_or_is_being_started_is_not_started_again(fleet: Any, slow: Slow) -> None:
    config = fleet.config()
    first = asyncio.create_task(fleet.manager.spawn_agent(config, "a"))
    await slow.begun.wait()
    for _ in range(2):
        with pytest.raises(RuntimeError, match=r"^Agent a is already running$"):
            await fleet.manager.spawn_agent(config, "a")
        slow.go_on.set()
        await first
    fleet.manager.processes["a"].returncode = 0
    assert await fleet.manager.spawn_agent(config, "a") == "a"


async def test_a_start_that_failed_is_over(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    config = fleet.config()
    spawn = fleet.pm._spawn_process

    def fail(*_args: Any) -> Any:
        raise OSError("no more processes")

    monkeypatch.setattr(fleet.pm, "_spawn_process", fail)
    with pytest.raises(RuntimeError, match=r"^Failed to spawn agent: no more processes$"):
        await fleet.manager.spawn_agent(config, "a")
    monkeypatch.setattr(fleet.pm, "_spawn_process", spawn)
    assert await fleet.manager.spawn_agent(config, "a") == "a"


async def test_an_agent_that_says_it_has_finished_is_ended_before_it_restarts(
    fleet: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr("provide.uterm.manager.routes.spawn.RESTART_POLL_S", 0)
    await fleet.manager.spawn_agent(fleet.config(), "a")
    first = fleet.manager.processes["a"]
    await fleet.ask("POST", "/agent/a/restart")
    await fleet.ask("POST", "/agent/a/status", json={"state": "completed"})
    await asyncio.gather(*fleet.manager._background_tasks)
    assert (first.returncode, fleet.states()) == (-15, {"a": "running"})
    assert fleet.manager.processes["a"].returncode is None


async def test_an_agent_that_says_it_has_finished_is_ended_before_it_is_forgotten(fleet: Any) -> None:
    await fleet.manager.spawn_agent(fleet.config(), "a")
    process = fleet.manager.processes["a"]
    await fleet.ask("POST", "/agent/a/status", json={"state": "completed"})
    answer = await fleet.ask("DELETE", "/agent/a")
    assert answer.json()["result"]["removed"] == "a"
    assert (process.returncode, fleet.states(), fleet.manager.processes) == (-15, {}, {})


async def test_a_process_that_has_ended_is_not_signalled(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    """Its number may be that of another by now."""
    stopped: list[str] = []

    async def stop(*, agent_id: str, **_more: Any) -> None:
        stopped.append(agent_id)

    monkeypatch.setattr(fleet.pm, "_stop_process_tree", stop)
    await fleet.manager.spawn_agent(fleet.config(), "a")
    fleet.manager.processes["a"].returncode = 0
    await fleet.pm.end_process("a")
    await fleet.pm.end_process("a")
    assert (stopped, fleet.manager.processes) == ([], {})


async def test_what_is_ended_is_ended_under_its_own_name(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    await fleet.manager.spawn_agent(fleet.config(), "a")
    process, stop = fleet.manager.processes["a"], AsyncMock()
    monkeypatch.setattr(fleet.pm, "_stop_process_tree", stop)
    await fleet.pm.end_process("a")
    stop.assert_awaited_once_with(agent_id="a", process=process)
