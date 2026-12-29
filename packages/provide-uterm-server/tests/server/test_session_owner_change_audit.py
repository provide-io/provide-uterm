#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who gives a session to whom is in the audit log."""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any
from unittest import mock

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.routes import sessions

ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}


@pytest.fixture
def client() -> Iterator[TestClient]:
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": [{"session_id": "s1", "connector_type": "shell", "auto_start": False, "owner": "ada"}],
        }
    )
    app = create_server_app(config, api_only=True)
    with TestClient(app, headers=ADMIN, client=("192.0.2.7", 5000)) as client:
        yield client


@pytest.fixture
def events() -> Iterator[list[Any]]:
    with mock.patch.object(sessions, "audit_event") as audit:
        yield audit.call_args_list


def _change(before: str | None, after: str | None) -> Any:
    return mock.call(
        "session.owner_change",
        principal="root",
        tenant_id=None,
        session_id="s1",
        session_tenant_id=None,
        source_ip="192.0.2.7",
        detail={"from": before, "to": after},
    )


def test_a_new_owner_is_recorded(client: TestClient, events: list[Any]) -> None:
    for owner in ("eve", None, "ada"):
        assert client.patch("/api/sessions/s1", json={"owner": owner}).status_code == 200
    assert events == [_change("ada", "eve"), _change("eve", None), _change(None, "ada")]


@pytest.mark.parametrize("body", [{"display_name": "x"}, {"owner": "ada"}, {"owner": 5}, {"owner": "eve", "tags": 5}])
def test_what_changes_no_owner_is_not(client: TestClient, events: list[Any], body: dict[str, Any]) -> None:
    client.patch("/api/sessions/s1", json=body)
    assert events == []


def test_a_change_that_fails_later_on_is_recorded(client: TestClient, events: list[Any]) -> None:
    hub = client.app.state.uterm_hub  # type: ignore[attr-defined]
    with mock.patch.object(hub, "set_input_mode", side_effect=RuntimeError("gone")), pytest.raises(RuntimeError):
        client.patch("/api/sessions/s1", json={"owner": "eve", "input_mode": "hijack"})
    assert client.get("/api/sessions/s1").json()["owner"] == "eve"
    assert events == [_change("ada", "eve")]
