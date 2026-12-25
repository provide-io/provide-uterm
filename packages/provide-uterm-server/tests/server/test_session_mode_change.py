#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Changing the input mode and the visibility of a session over HTTP."""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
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
