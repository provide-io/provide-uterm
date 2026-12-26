#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A request no handler can use is the caller's error, never a server fault."""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any

import pytest
from fastapi.testclient import TestClient

from provide.uterm.server import create_server_app, default_server_config

if TYPE_CHECKING:
    from pathlib import Path

ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}


@pytest.fixture
def client(tmp_path: Path) -> Any:
    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.auth.api_keys_enabled = True
    config.profiles.directory = tmp_path / "profiles"
    config.recording.directory = tmp_path / "recordings"
    client = TestClient(create_server_app(config, api_only=True), raise_server_exceptions=False, headers=ADMIN)
    created = client.post("/api/sessions", json={"session_id": "s1", "connector_type": "shell"})
    assert created.status_code == 200, created.text
    return client


@pytest.mark.parametrize("route", ["watch", "stream"])
@pytest.mark.parametrize("pattern", ["(", "["])
def test_a_pattern_that_cannot_be_used(client: Any, route: str, pattern: str) -> None:
    response = client.get(f"/api/sessions/s1/events/{route}", params={"pattern": pattern, "timeout_ms": 100})
    assert (response.status_code, response.json()) == (422, {"detail": "invalid pattern: not a valid regex"})


def test_a_pattern_that_can_be_used(client: Any) -> None:
    response = client.get("/api/sessions/s1/events/watch", params={"pattern": "a|b", "timeout_ms": 100})
    assert response.status_code == 200, response.text


@pytest.mark.parametrize("body", ["[]", "null", "1", '"x"', "{", ""])
def test_a_fanout_body_that_is_not_an_object(client: Any, body: str) -> None:
    group = client.post("/api/fanout/groups", json={"name": "g", "worker_ids": ["s1"]}).json()["group_id"]
    for path in ("groups", f"groups/{group}/send", f"groups/{group}/grants"):
        response = client.post(f"/api/fanout/{path}", content=body, headers={"Content-Type": "application/json"})
        assert (response.status_code, response.json()) == (422, {"detail": "request body must be a JSON object"}), path


@pytest.mark.parametrize("filt", [[], ["stopped"], None, "stopped", 1])
def test_a_bulk_delete_filter_that_is_not_an_object_deletes_nothing(client: Any, filt: Any) -> None:
    response = client.request("DELETE", "/api/sessions", json={"filter": filt})
    assert (response.status_code, response.json()) == (422, {"detail": "filter must be an object"})
    assert client.get("/api/sessions/s1").status_code == 200


@pytest.mark.parametrize("body", [{}, {"session_id": None}, {"display_name": "x"}])
def test_a_session_with_no_id(client: Any, body: dict[str, Any]) -> None:
    response = client.post("/api/sessions", json=body)
    assert (response.status_code, response.json()) == (422, {"detail": "session_id is required"})


@pytest.mark.parametrize("port", ["ssh", [22], {"n": 1}, True, 1.5e999])
def test_a_profile_port_that_is_not_a_number(client: Any, port: Any) -> None:
    body = json.dumps({"name": "p", "port": port})
    response = client.post("/api/profiles", content=body, headers={"Content-Type": "application/json"})
    assert (response.status_code, response.json()) == (422, {"detail": "port must be a whole number"})


@pytest.mark.parametrize(
    ("field", "detail"),
    [
        ("visibility", "Input should be 'private' or 'shared'"),
        ("input_mode", "Input should be 'open' or 'hijack'"),
        ("connector_type", "Input should be 'ssh', 'telnet', 'websocket', 'ushell' or 'shell'"),
    ],
)
def test_a_profile_choice_that_does_not_exist(client: Any, field: str, detail: str) -> None:
    response = client.post("/api/profiles", json={"name": "p", field: "bogus"})
    assert (response.status_code, response.json()) == (422, {"detail": detail})
    assert client.get("/api/profiles").json() == []


@pytest.mark.parametrize("expires", ["soon", [], {}, True, "1.5"])
def test_an_api_key_lifetime_that_is_not_a_number(client: Any, expires: Any) -> None:
    response = client.post("/api/keys", json={"name": "k", "scopes": ["viewer"], "expires_in_s": expires})
    assert (response.status_code, response.json()) == (422, {"detail": "expires_in_s must be a whole number"})


def test_an_api_key_lifetime_that_is_a_number(client: Any) -> None:
    for expires in (None, 60, "60"):
        body = {"name": "k", "scopes": ["viewer"], "expires_in_s": expires}
        response = client.post("/api/keys", json=body, headers={"x-uterm-tenant": "acme"})
        assert response.status_code == 200, response.text
