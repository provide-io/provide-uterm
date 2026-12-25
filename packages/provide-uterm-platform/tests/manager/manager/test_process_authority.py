#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a caller's agent id and a worker's own report may make the manager do.

The id becomes a file name and an argument; the reported pid is a number a
worker chose. Neither may reach outside the processes the manager started.
"""

from __future__ import annotations

import os
import signal
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from provide.uterm.manager._monitor import _handle_bust_respawn
from provide.uterm.manager.config import ManagerConfig
from provide.uterm.manager.core import AgentManager
from provide.uterm.manager.models import AgentStatusBase
from provide.uterm.manager.process import AgentProcessManager

_REPORTED_PID = 4242


@pytest.fixture
def pm(tmp_path: Path) -> AgentProcessManager:
    manager = AgentManager(ManagerConfig(state_file=str(tmp_path / "state.json")))
    worker = SimpleNamespace(worker_module="fake.worker", configure_worker_env=MagicMock())
    pm = AgentProcessManager(manager, worker_registry={"default": worker}, log_dir=str(tmp_path / "logs"))
    manager.agent_process_manager = pm
    return pm


@pytest.fixture
def config(tmp_path: Path) -> str:
    path = tmp_path / "agent.yaml"
    path.write_text("worker_type: default\n")
    return str(path)


@pytest.mark.parametrize(
    "agent_id",
    ["../escape", "a/b", "/abs", "..", "", " agent_001", "agent_001\n", "agent.001", "--config", "a\x00b", "agenté"],
)
async def test_an_agent_id_that_is_not_a_plain_name_is_refused(
    pm: AgentProcessManager, config: str, tmp_path: Path, agent_id: str
) -> None:
    pm._policy_gate = AsyncMock()
    with pytest.raises(RuntimeError) as refused:
        await pm.spawn_agent(config, agent_id)
    assert str(refused.value) == f"Invalid agent id: {agent_id!r}"
    pm._policy_gate.intercept_spawn.assert_not_awaited()
    assert sorted(path.name for path in tmp_path.iterdir()) == ["agent.yaml"]


@pytest.mark.parametrize("agent_id", ["agent_001", "worker-a", "_", "7", "A"])
async def test_a_plain_name_is_spawned(pm: AgentProcessManager, config: str, agent_id: str) -> None:
    with patch.object(pm, "_spawn_process", return_value=MagicMock(pid=1234)):
        assert await pm.spawn_agent(config, agent_id) == agent_id


async def test_a_reported_pid_is_never_signalled_by_kill(pm: AgentProcessManager) -> None:
    pm.manager.agents["w"] = AgentStatusBase(agent_id="w", pid=_REPORTED_PID, state="running")
    with patch.object(os, "killpg") as killpg, patch.object(os, "getpgid") as getpgid:
        await pm.kill_agent("w")
    killpg.assert_not_called()
    getpgid.assert_not_called()
    assert pm.manager.agents["w"].state == "stopped"


async def test_kill_signals_the_spawned_process_whatever_its_agent_reported(pm: AgentProcessManager) -> None:
    pm.manager.agents["w"] = AgentStatusBase(agent_id="w", pid=_REPORTED_PID, state="running")
    pm.manager.processes["w"] = MagicMock(pid=77)
    with patch.object(os, "killpg") as killpg, patch.object(os, "getpgid", side_effect=lambda pid: pid):
        await pm.kill_agent("w")
    killpg.assert_called_once_with(77, signal.SIGTERM)


@pytest.mark.parametrize("spawned", [True, False])
async def test_a_bust_respawn_signals_only_the_spawned_process(pm: AgentProcessManager, spawned: bool) -> None:
    agent = MagicMock(agent_id="w", pid=_REPORTED_PID, state="running", activity_context="BUST")
    pm.manager.agents["w"] = agent
    pm.manager.bust_respawn = True
    if spawned:
        pm.manager.processes["w"] = MagicMock(pid=77)
    with (
        patch.object(pm.manager, "broadcast_status", AsyncMock()),
        patch.object(os, "killpg") as killpg,
        patch.object(os, "getpgid", side_effect=lambda pid: pid),
    ):
        await _handle_bust_respawn(pm)
    assert [call.args for call in killpg.call_args_list] == ([(77, signal.SIGTERM)] if spawned else [])
    assert agent.state == "stopped"
