#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An agent is started from the path that was looked at, wherever the given one leads by then."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.manager.mcp_tools import register_manager_tools

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of()


async def _spawn(fleet: Any, path: str) -> Any:
    return await fleet.ask("POST", "/swarm/spawn", params={"config_path": path, "agent_id": "a"})


async def _batch(fleet: Any, path: str) -> Any:
    answer = await fleet.ask("POST", "/swarm/spawn-batch", json={"config_paths": [path]})
    await asyncio.gather(*fleet.pm._spawn_tasks)
    return answer


async def _tool(fleet: Any, path: str) -> Any:
    tools: dict[str, Any] = {}

    class App:
        def tool(self) -> Any:
            return lambda function: tools.setdefault(function.__name__, function)

    register_manager_tools(App(), manager=fleet.manager)
    said = await tools["swarm_spawn_batch"]([path])
    await asyncio.gather(*fleet.pm._spawn_tasks)
    return said


@pytest.mark.parametrize("start", [_spawn, _batch, _tool])
async def test_a_link_is_followed_once(fleet: Any, start: Callable[..., Any]) -> None:
    real = fleet.config("real.yaml")
    link = fleet.directory / "configs" / "link.yaml"
    link.symlink_to(real)
    await start(fleet, str(link))
    assert [config for _, config in fleet.started] == [real]
    assert [agent.config for agent in fleet.manager.agents.values()] == [real]


@pytest.mark.parametrize("start", [_spawn, _batch])
async def test_what_is_no_path_is_refused(fleet: Any, start: Callable[..., Any]) -> None:
    answer = await start(fleet, "a\0.yaml")
    assert (answer.status_code, answer.json()) == (400, {"error": "config_path is outside the spawn config dir"})
    assert fleet.started == []
