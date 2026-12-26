#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An agent whose process is started again."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.manager._monitor import _handle_exited_processes

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of()


async def _run_and_end(fleet: Any, code: int) -> Any:
    """Have agent ``a`` run and its process end with *code*."""
    await fleet.manager.spawn_agent(fleet.config(), "a")
    fleet.manager.processes["a"].returncode = code
    await _handle_exited_processes(fleet.pm)
    return fleet.manager.agents["a"]


async def test_how_the_last_process_ended_is_forgotten(fleet: Any) -> None:
    agent = await _run_and_end(fleet, 3)
    assert (agent.state, agent.exit_reason) == ("error", "exit_code_3")
    agent.error_type, agent.error_timestamp = "Told", 5.0
    await fleet.manager.spawn_agent(fleet.config(), "a")
    names = ("error_message", "error_type", "error_timestamp", "exit_reason", "stopped_at", "completed_at")
    assert {name: getattr(agent, name) for name in names} == dict.fromkeys(names)


async def test_an_end_is_judged_by_itself(fleet: Any) -> None:
    """The error of the process before made one of an agent that did what it was to do."""
    await _run_and_end(fleet, 3)
    agent = await _run_and_end(fleet, 0)
    assert (agent.state, agent.exit_reason, agent.error_message) == ("completed", "target_reached", None)
    assert agent.completed_at is not None
    agent = await _run_and_end(fleet, 4)
    assert (agent.state, agent.exit_reason, agent.completed_at) == ("error", "exit_code_4", None)
