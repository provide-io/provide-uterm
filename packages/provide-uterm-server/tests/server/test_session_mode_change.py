#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Changing the input mode and the visibility of a session over HTTP."""

from __future__ import annotations

import time
from collections.abc import Iterator
from typing import Any
from unittest.mock import AsyncMock

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.bridge.models import HijackSession
from provide.uterm.server.config import config_from_mapping

ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}


@pytest.fixture
def client() -> Iterator[TestClient]:
    session = {"session_id": "s1", "connector_type": "shell", "auto_start": False, "input_mode": "hijack"}
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": [session],
        }
    )
    with TestClient(create_server_app(config, api_only=True), headers=ADMIN) as client:
        yield client


@pytest.mark.parametrize("value", [["open"], {}, None, 1])
@pytest.mark.parametrize(
    ("field", "said"),
    [
        ("input_mode", "input_mode must be 'open' or 'hijack'"),
        ("visibility", "visibility must be 'public', 'operator', or 'private'"),
    ],
)
def test_a_value_that_is_no_text_is_refused(client: TestClient, field: str, said: str, value: Any) -> None:
    for answer in (
        client.post("/api/sessions", json={"session_id": "s2", field: value}),
        client.patch("/api/sessions/s1", json={field: value}),
    ):
        assert (answer.status_code, answer.json()) == (422, {"detail": said})


@pytest.mark.parametrize("mode", [" open", "open\n", "hijack ", "Open", ""])
def test_a_mode_is_spelled_exactly(client: TestClient, mode: str) -> None:
    """As ``/worker/{id}/input_mode`` has it: what is not the word itself is refused."""
    answer = client.post("/api/sessions/s1/mode", json={"input_mode": mode})
    assert (answer.status_code, answer.json()) == (422, {"detail": "input_mode must be 'open' or 'hijack'"})
    assert client.get("/api/sessions/s1").json()["input_mode"] == "hijack"


@pytest.mark.parametrize(("method", "path"), [("POST", "/api/sessions/s1/mode"), ("PATCH", "/api/sessions/s1")])
def test_opening_a_hijacked_session_releases_it(client: TestClient, method: str, path: str) -> None:
    hub = client.app.state.uterm_hub  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
    assert client.portal is not None
    client.portal.call(hub.register_worker, "s1", AsyncMock())
    state = hub.registry.get("s1")
    state.input_mode = "hijack"
    state.hijack_session = HijackSession("h1", "alice", time.monotonic() + 60)
    answer = client.request(method, path, json={"input_mode": "open"})
    assert (answer.status_code, answer.json()["input_mode"]) == (200, "open")
    assert state.input_mode == "open"
    assert state.hijack_session is None
