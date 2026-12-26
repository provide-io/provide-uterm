#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a fan-out request may ask for: a wait, a threshold and names of a sensible size."""

from __future__ import annotations

from collections.abc import Iterator
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping

ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
GROUPS = "/api/fanout/groups"
LONGEST_WAIT = 600_000


@pytest.fixture(scope="module")
def client() -> Iterator[TestClient]:
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "fanout_allow_unknown_members": True,
            "sessions": [{"session_id": "s1", "connector_type": "shell", "auto_start": False}],
        }
    )
    with TestClient(create_server_app(config, api_only=True), headers=ADMIN) as client:
        yield client


def _group(client: TestClient, **fields: Any) -> Any:
    return client.post(GROUPS, json={"name": "g", "worker_ids": ["s1"], **fields})


@pytest.mark.parametrize(
    ("field", "value", "kind"),
    [
        ("quiesce_ms", -1, "a whole number from 0 to 600000"),
        ("quiesce_ms", LONGEST_WAIT + 1, "a whole number from 0 to 600000"),
        ("max_response_ms", -1, "a whole number from 0 to 600000"),
        ("max_response_ms", LONGEST_WAIT + 1, "a whole number from 0 to 600000"),
        ("divergence_threshold", -0.01, "a number from 0 to 1"),
        ("divergence_threshold", 1.01, "a number from 0 to 1"),
        ("name", "é" * 201, "a string of at most 200 characters"),
        ("worker_ids", ["s1", "../s1"], "a list of session ids"),
        ("worker_ids", [""], "a list of session ids"),
        ("worker_ids", ["s1\n"], "a list of session ids"),
        ("worker_ids", ["é" * 101], "a list of session ids"),
    ],
)
def test_a_group_out_of_range(client: TestClient, field: str, value: Any, kind: str) -> None:
    answer = _group(client, **{field: value})
    assert (answer.status_code, answer.json()) == (422, {"detail": f"{field} must be {kind}"})


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("quiesce_ms", 0),
        ("quiesce_ms", LONGEST_WAIT),
        ("max_response_ms", 0),
        ("max_response_ms", LONGEST_WAIT),
        ("divergence_threshold", 0),
        ("divergence_threshold", 1),
        ("name", "é" * 200),
        ("worker_ids", ["é" * 100]),
    ],
)
def test_a_group_at_the_edge_of_the_range(client: TestClient, field: str, value: Any) -> None:
    assert _group(client, **{field: value}).status_code == 200


@pytest.mark.parametrize("field", ["quiesce_ms", "max_response_ms"])
@pytest.mark.parametrize("value", [-1, LONGEST_WAIT + 1])
def test_input_out_of_range(client: TestClient, field: str, value: int) -> None:
    group = _group(client).json()["group_id"]
    answer = client.post(f"{GROUPS}/{group}/send", json={"data": "ls", field: value})
    assert (answer.status_code, answer.json()) == (
        422,
        {"detail": f"{field} must be a whole number from 0 to 600000"},
    )


def test_a_grantee_has_a_length(client: TestClient) -> None:
    group = _group(client).json()["group_id"]
    longest = client.post(f"{GROUPS}/{group}/grants", json={"grantee": "é" * 1024})
    assert longest.status_code == 204
    longer = client.post(f"{GROUPS}/{group}/grants", json={"grantee": "é" * 1025})
    assert (longer.status_code, longer.json()) == (
        422,
        {"detail": "grantee must be a string of at most 1024 characters"},
    )
