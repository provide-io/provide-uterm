#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How deep the JSON of a request to the manager nests is checked before a route parses it."""

from __future__ import annotations

from typing import TYPE_CHECKING, Annotated, Any

import pytest
from fastapi import APIRouter, Body
from fastapi.testclient import TestClient

from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig

if TYPE_CHECKING:
    from pathlib import Path


@pytest.mark.parametrize(("levels", "status"), [(64, 200), (65, 422), (5000, 422), (200_000, 422)])
def test_a_body_that_nests_too_deep_is_malformed(tmp_path: Path, levels: int, status: int) -> None:
    router = APIRouter()

    @router.post("/taken")
    async def taken(_body: Annotated[Any, Body()]) -> None: ...

    config = ManagerConfig(
        state_file=str(tmp_path / "state.json"),
        timeseries_dir=str(tmp_path / "metrics"),
        log_dir=str(tmp_path / "logs"),
    )
    app, _manager = create_manager_app(config, extra_routers=[router])
    client = TestClient(app, raise_server_exceptions=False)
    body = "[" * levels + "]" * levels
    assert client.post("/taken", content=body, headers={"content-type": "application/json"}).status_code == status
