#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The tools reach a manager that wants a token, over a real connection."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

import pytest
import uvicorn

from provide.uterm.manager.mcp_tools import TOOL_COUNT, register_manager_tools

if TYPE_CHECKING:
    from collections.abc import AsyncIterator, Callable

TOKEN = "t" * 32


@pytest.fixture
def fleet(fleet_of: Callable[..., Any], monkeypatch: pytest.MonkeyPatch) -> Any:
    monkeypatch.setenv("UTERM_MANAGER_API_TOKEN", TOKEN)
    return fleet_of()


@pytest.fixture
async def base_url(fleet: Any) -> AsyncIterator[str]:
    server = uvicorn.Server(uvicorn.Config(fleet.app, port=0, log_level="critical", lifespan="off"))
    serving = asyncio.create_task(server.serve())
    while not server.started:
        await asyncio.sleep(0.01)
    host, port = server.servers[0].sockets[0].getsockname()
    yield f"http://{host}:{port}"
    server.should_exit = True
    await serving


def _tools(**where: Any) -> dict[str, Any]:
    tools: dict[str, Any] = {}

    class App:
        def tool(self) -> Any:
            return lambda function: tools.setdefault(function.__name__, function)

    assert register_manager_tools(App(), **where) == TOOL_COUNT == len(tools)
    return tools


async def test_the_token_opens_every_route_there_is_a_tool_for(fleet: Any, base_url: str) -> None:
    tools = _tools(base_url=base_url, token=TOKEN)
    await fleet.manager.spawn_agent(fleet.config(), "a")
    given = {"swarm_spawn_batch": {"config_paths": [fleet.config()]}, "swarm_set_desired": {"count": 0}}
    of_one = {"agent_id": "a"}
    # The fleet is ended last.
    for name, tool in sorted(tools.items(), key=lambda one: one[0] in ("agent_kill", "swarm_kill_all", "swarm_clear")):
        wants_one = name.startswith("agent_") and name != "agent_list"
        said = await tool(**(of_one if wants_one else given.get(name, {})))
        assert "error" not in said or said["error"] == "Agent a not found", name


async def test_without_the_token_none_does(base_url: str) -> None:
    for more in ({}, {"token": None}, {"token": ""}, {"token": "another"}):
        assert await _tools(base_url=base_url, **more)["swarm_status"]() == {"error": "Unauthorized"}


async def test_an_id_is_one_part_of_the_path(fleet: Any, base_url: str) -> None:
    """A model that names an agent asks for nothing else."""
    await fleet.manager.spawn_agent(fleet.config(), "a")
    tools = _tools(base_url=base_url, token=TOKEN)
    for agent_id in ("../swarm/kill-all?", "a/restart?", "a/pause#", "..", "a?x"):
        for name in ("agent_pause", "agent_kill", "agent_status", "agent_resume", "agent_restart", "agent_events"):
            assert "error" in await tools[name](agent_id=agent_id), (name, agent_id)
    assert (fleet.states(), fleet.manager.agents["a"].paused) == ({"a": "running"}, False)
    assert fleet.manager.agents["a"].manager_command_history == []
