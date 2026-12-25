#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A manager without a token listens on no address that others can reach."""

from __future__ import annotations

from pathlib import Path
from unittest.mock import AsyncMock

import pytest
import uvicorn

from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig
from provide.uterm.manager.core import AgentManager

_TOKEN_VAR = "UTERM_MANAGER_API_TOKEN"
_OPT_OUT_VAR = "UTERM_MANAGER_ALLOW_UNAUTHENTICATED"


@pytest.fixture
def served(monkeypatch: pytest.MonkeyPatch) -> AsyncMock:
    for name in (_TOKEN_VAR, _OPT_OUT_VAR):
        monkeypatch.delenv(name, raising=False)
    serve = AsyncMock()
    monkeypatch.setattr(uvicorn.Server, "serve", serve)
    return serve


def _manager(tmp_path: Path) -> AgentManager:
    config = ManagerConfig(
        host="127.0.0.1", state_file=str(tmp_path / "state.json"), log_dir=str(tmp_path), timeseries_dir=str(tmp_path)
    )
    _app, manager = create_manager_app(config)
    return manager


async def _stop(manager: AgentManager) -> None:
    for task in list(manager._background_tasks):
        task.cancel()


async def test_the_address_given_to_run_is_checked_too(served: AsyncMock, tmp_path: Path) -> None:
    """The check at the start saw the address of the configuration."""
    manager = _manager(tmp_path)
    with pytest.raises(RuntimeError, match=r"non-loopback host \('0\.0\.0\.0'\)"):
        await manager.run(host="0.0.0.0")
    served.assert_not_awaited()
    assert not manager._background_tasks


async def test_an_address_changed_after_the_start_is_checked_too(served: AsyncMock, tmp_path: Path) -> None:
    manager = _manager(tmp_path)
    manager.config.host = "192.0.2.1"
    with pytest.raises(RuntimeError, match=r"non-loopback host \('192\.0\.2\.1'\)"):
        await manager.run()
    served.assert_not_awaited()


@pytest.mark.parametrize(
    ("host", "variables"),
    [
        (None, {}),
        ("::1", {}),
        ("0.0.0.0", {_OPT_OUT_VAR: "1"}),
        ("0.0.0.0", {_TOKEN_VAR: "t" * 32}),
    ],
)
async def test_what_may_run_runs(
    served: AsyncMock, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, host: str | None, variables: dict[str, str]
) -> None:
    for name, value in variables.items():
        monkeypatch.setenv(name, value)
    manager = _manager(tmp_path)
    try:
        await manager.run(host=host)
    finally:
        await _stop(manager)
    served.assert_awaited_once()
