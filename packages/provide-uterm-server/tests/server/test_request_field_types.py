#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A body field of the wrong type is refused with a 422 and changes nothing.

Most of these used to be a 500. A bulk delete by an age of ``NaN`` was worse:
no comparison with a NaN holds, so it deleted every stopped session.
"""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server import create_server_app, default_server_config

ADMIN = {"x-uterm-principal": "alice", "x-uterm-role": "admin", "content-type": "application/json"}


@pytest.fixture
def client(tmp_path: Path) -> Iterator[TestClient]:
    config = default_server_config()
    config.sessions = []
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.recording.directory = tmp_path
    client = TestClient(create_server_app(config, api_only=True), raise_server_exceptions=False)
    assert client.post("/api/sessions", json={"session_id": "s1", "tags": ["ops"]}, headers=ADMIN).status_code == 200
    client.app.state.uterm_registry._runtimes["s1"]._stopped_at = 1.0  # type: ignore[attr-defined]
    yield client


def _send(client: TestClient, method: str, path: str, body: str) -> tuple[int, Any]:
    response = client.request(method, path, content=body, headers=ADMIN)
    return response.status_code, response.json()


def _sessions(client: TestClient) -> list[tuple[str, list[str]]]:
    return [(s["session_id"], s["tags"]) for s in client.get("/api/sessions", headers=ADMIN).json()]


@pytest.mark.parametrize(
    "age", ["NaN", '"nan"', "Infinity", "-Infinity", "1e999", "1" + "0" * 400, "true", '"old"', "[]", "{}"]
)
def test_a_bulk_delete_needs_a_finite_age(client: TestClient, age: str) -> None:
    answer = _send(client, "DELETE", "/api/sessions", f'{{"filter": {{"older_than_s": {age}}}}}')
    assert answer == (422, {"detail": "older_than_s must be a finite number"})
    assert _sessions(client) == [("s1", ["ops"])]


@pytest.mark.parametrize("age", ["60", '"60"', "0.5"])
def test_a_bulk_delete_by_age(client: TestClient, age: str) -> None:
    answer = _send(client, "DELETE", "/api/sessions", f'{{"filter": {{"older_than_s": {age}}}}}')
    assert answer == (200, {"deleted": 1})


@pytest.mark.parametrize(
    ("field", "detail"),
    [
        *(
            (f'"connector_config": {v}', "connector_config must be an object")
            for v in ("null", "5", '"x"', '[["a", 1]]')
        ),
        *((f'"tags": {v}', "tags must be a list of strings") for v in ("null", "5", '"ops"', '{"a": 1}', '["a", 1]')),
    ],
)
def test_session_fields_are_the_type_they_say(client: TestClient, field: str, detail: str) -> None:
    refused = (422, {"detail": detail})
    assert _send(client, "POST", "/api/sessions", f'{{"session_id": "s2", {field}}}') == refused
    assert _send(client, "PATCH", "/api/sessions/s1", f"{{{field}}}") == refused
    assert _sessions(client) == [("s1", ["ops"])]


@pytest.mark.parametrize("members", ["null", "5", '"s1"', '{"s1": 1}', "[5]", '[["s1"]]', '["s1", null]'])
def test_fanout_members_are_a_list_of_names(client: TestClient, members: str) -> None:
    answer = _send(client, "POST", "/api/fanout/groups", f'{{"worker_ids": {members}}}')
    assert answer == (422, {"detail": "worker_ids must be a list of strings"})
    assert client.get("/api/fanout/groups", headers=ADMIN).json() == []


NOT_TEXT = ("null", "5", '["ls"]', "{}")
NOT_WHOLE = ('"soon"', "[]", "{}", "true", "NaN", "1e999", "1" + "0" * 400)


@pytest.mark.parametrize(
    ("field", "values", "wanted"),
    [
        ("name", NOT_TEXT, "a string"),
        ("mode", ("null", "5", '"both"', '["parallel"]', "{}"), "parallel or sequential"),
        ("stop_on_first_error", ("null", "1", '"yes"', "[]"), "true or false"),
        ("error_pattern", ("5", "true", '["x"]', "{}"), "a string"),
        ("quiesce_ms", NOT_WHOLE, "a whole number"),
        ("max_response_ms", NOT_WHOLE, "a whole number"),
        ("divergence_threshold", ('"much"', "[]", "true", "NaN", "Infinity", "1e999"), "a finite number"),
    ],
)
def test_fanout_group_fields_are_the_type_they_say(
    client: TestClient, field: str, values: tuple[str, ...], wanted: str
) -> None:
    for value in values:
        answer = _send(
            client, "POST", "/api/fanout/groups", f'{{"name": "g", "worker_ids": ["s1"], "{field}": {value}}}'
        )
        assert answer == (422, {"detail": f"{field} must be {wanted}"}), value
    assert client.get("/api/fanout/groups", headers=ADMIN).json() == []


def _group(client: TestClient, **fields: Any) -> str:
    created = client.post("/api/fanout/groups", json={"name": "g", "worker_ids": ["s1"], **fields}, headers=ADMIN)
    assert created.status_code == 200
    return str(created.json()["group_id"])


def test_fanout_group_fields_of_the_right_type_are_kept(client: TestClient) -> None:
    groups = client.app.state.uterm_hub.fan_out_controller._store._groups  # type: ignore[attr-defined]

    def kept(**fields: Any) -> list[Any]:
        group = groups[_group(client, **fields)]
        names = ("name", "mode", "stop_on_first_error", "error_pattern", "quiesce_ms", "max_response_ms")
        return [*(getattr(group, name) for name in names), group.divergence_threshold]

    asked = ["fleet", "sequential", True, "ERR", 100, 2000, 0.0]
    names = ("name", "mode", "stop_on_first_error", "error_pattern", "quiesce_ms", "max_response_ms")
    assert kept(**dict(zip(names, asked, strict=False)), divergence_threshold=0) == asked
    defaults = ["g", "parallel", False, None, 500, 10_000, 0.8]
    assert kept() == defaults
    assert kept(error_pattern=None, quiesce_ms=None, max_response_ms=None, divergence_threshold=None) == defaults
    assert kept(quiesce_ms="100", max_response_ms=0)[4:6] == [100, 0]


@pytest.mark.parametrize(
    ("route", "field", "values", "wanted"),
    [
        ("send", "data", NOT_TEXT, "a string"),
        ("send", "quiesce_ms", NOT_WHOLE, "a whole number"),
        ("send", "max_response_ms", NOT_WHOLE, "a whole number"),
        ("grants", "grantee", NOT_TEXT, "a string"),
    ],
)
def test_fields_sent_to_a_fanout_group_are_the_type_they_say(
    client: TestClient, route: str, field: str, values: tuple[str, ...], wanted: str
) -> None:
    group = _group(client)
    for value in values:
        body = f'{{"data": "x", "{field}": {value}}}'
        answer = _send(client, "POST", f"/api/fanout/groups/{group}/{route}", body)
        assert answer == (422, {"detail": f"{field} must be {wanted}"}), value
