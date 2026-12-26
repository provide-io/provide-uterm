#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A manager that stops takes its workers with it, and writes the fleet down."""

from __future__ import annotations

import asyncio
import json
import threading
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, patch

import pytest
import uvicorn
from provide.uterm.defaults import TerminalDefaults

from provide.uterm.manager import process_impl

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of()


def _saved(fleet: Any) -> dict[str, Any]:
    return json.loads(Path(fleet.manager.state_file).read_text())


async def test_every_worker_is_ended_and_the_fleet_written_down(fleet: Any) -> None:
    for name in ("a", "b"):
        await fleet.manager.spawn_agent(fleet.config(), name)
    fleet.manager.set_desired(2)
    processes = list(fleet.manager.processes.values())
    await fleet.manager.close()
    assert [process.returncode for process in processes] == [-15, -15]
    saved = _saved(fleet)
    assert saved["desired_agents"] == 2
    assert {agent_id: agent["state"] for agent_id, agent in saved["agents"].items()} == {"a": "stopped", "b": "stopped"}


async def test_nothing_is_started_any_more(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.manager.routes.spawn.RESTART_POLL_S", 0)
    await fleet.manager.spawn_agent(fleet.config(), "a")
    await fleet.ask("POST", "/agent/a/restart")
    await fleet.manager.start_spawn_swarm([fleet.config()] * 2, group_size=1, group_delay=0.01)
    assert fleet.pm._closing is False
    await fleet.manager.close()
    before = list(fleet.started)
    await asyncio.sleep(0.05)
    assert (fleet.started, fleet.manager.processes, fleet.manager._background_tasks) == (before, {}, set())
    with pytest.raises(RuntimeError, match=r"^Manager is shutting down$"):
        await fleet.manager.spawn_agent(fleet.config(), "b")


async def test_a_worker_that_cannot_be_ended_keeps_no_other_running(
    fleet: Any, monkeypatch: pytest.MonkeyPatch
) -> None:
    for name in ("a", "b"):
        await fleet.manager.spawn_agent(fleet.config(), name)
    b = fleet.manager.processes["b"]
    stop = fleet.pm._stop_process_tree

    async def stop_b(*, agent_id: str, **more: Any) -> None:
        if agent_id == "a":
            raise OSError("not permitted")
        await stop(agent_id=agent_id, **more)

    monkeypatch.setattr(fleet.pm, "_stop_process_tree", stop_b)
    with patch.object(process_impl, "logger") as logger:
        await fleet.manager.close()
    logger.error.assert_called_once_with("failed_to_kill_agent", agent_id="a", error="not permitted")
    assert b.returncode == -15
    assert _saved(fleet)["agents"]["b"]["state"] == "stopped"


async def test_a_round_of_the_monitor_is_gone_through(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    """It has taken processes out of the books that it is still ending."""
    begun, ended = asyncio.Event(), []

    async def end_quiet(_pm: Any) -> None:
        begun.set()
        await asyncio.sleep(0.02)
        ended.append("a")

    monkeypatch.setattr(process_impl, "_handle_heartbeat_timeouts", end_quiet)
    monitor = asyncio.create_task(fleet.pm.monitor_processes())
    fleet.manager._background_tasks.add(monitor)
    await begun.wait()
    await fleet.manager.close()
    assert (ended, monitor.cancelled()) == (["a"], True)


async def test_the_last_state_is_the_one_that_stays(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    """Also when an older one is still being written."""
    begun, go_on = threading.Event(), threading.Event()
    replace = Path.replace

    def slowly(self: Path, target: Path) -> Path:
        if not begun.is_set():
            begun.set()
            assert go_on.wait(10)
        return replace(self, target)

    monkeypatch.setattr(Path, "replace", slowly)
    first = asyncio.create_task(fleet.manager.save())
    await asyncio.to_thread(begun.wait, 10)
    first.cancel()
    fleet.manager.desired_agents = 7
    last = asyncio.create_task(fleet.manager.save())
    await asyncio.sleep(0.02)
    go_on.set()
    await last
    assert _saved(fleet)["desired_agents"] == 7


async def test_a_manager_without_a_place_for_its_state_keeps_none(fleet_of: Callable[..., Any]) -> None:
    fleet = fleet_of(state_file="")
    await fleet.manager.close()
    assert not list(fleet.directory.glob("**/*.tmp"))


async def _run(fleet: Any, monkeypatch: pytest.MonkeyPatch, *, started: bool) -> uvicorn.Config:
    """Run the manager with a server that serves nobody, and give the settings it was given."""
    seen: list[uvicorn.Config] = []

    async def serve(server: uvicorn.Server) -> None:
        seen.append(server.config)
        if started:
            server.servers = []
            server.lifespan = AsyncMock()
            await server.shutdown()
            assert fleet.manager.processes == {}

    monkeypatch.setattr(uvicorn.Server, "serve", serve)
    await fleet.manager.spawn_agent(fleet.config(), "a")
    await fleet.manager.run()
    return seen[0]


async def test_it_ends_with_the_server(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    fleet.manager.term_hub = AsyncMock()
    config = await _run(fleet, monkeypatch, started=True)
    assert config.timeout_graceful_shutdown == TerminalDefaults.SHUTDOWN_LIMIT_S
    assert _saved(fleet)["agents"]["a"]["state"] == "stopped"
    fleet.manager.term_hub.shutdown.assert_awaited_once_with()


async def test_a_manager_that_never_served_leaves_the_state_alone(fleet: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    """Its port may be taken by another one, whose state it is."""
    await _run(fleet, monkeypatch, started=False)
    assert fleet.manager.processes == {}
    assert not Path(fleet.manager.state_file).exists()
