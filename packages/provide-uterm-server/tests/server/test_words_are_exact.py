#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A field that takes one of a few words takes the word itself: no blanks around it, no other case."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.runtime import HostedSessionRuntime

ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin", "X-Uterm-Tenant": "acme"}
SESSION = {"session_id": "s1", "connector_type": "shell", "auto_start": False, "tenant_id": "acme"}
TARGET = {"display_name": "vm", "protocol": "rfb", "endpoint": "vm.example:5900"}

#: Where, the rest of the body, the field, and a word it takes.
FIELDS: list[tuple[str, str, dict[str, Any], str, str]] = [
    ("POST", "/api/connect", {}, "connector_type", "shell"),
    ("POST", "/api/connect", {"connector_type": "shell"}, "input_mode", "open"),
    ("POST", "/api/sessions", {"session_id": "s2"}, "connector_type", "shell"),
    ("POST", "/api/sessions", {"session_id": "s2"}, "input_mode", "open"),
    ("POST", "/api/sessions", {"session_id": "s2"}, "visibility", "private"),
    ("PATCH", "/api/sessions/s1", {}, "input_mode", "open"),
    ("PATCH", "/api/sessions/s1", {}, "visibility", "private"),
    ("POST", "/api/sessions/s1/mode", {}, "input_mode", "open"),
    ("POST", "/worker/s1/input_mode", {}, "input_mode", "open"),
    ("POST", "/api/profiles", {"name": "p"}, "connector_type", "ssh"),
    ("POST", "/api/profiles", {"name": "p", "connector_type": "ssh"}, "visibility", "private"),
    ("POST", "/api/graphical-targets", TARGET, "protocol", "rfb"),
]


@pytest.fixture
def client(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[TestClient]:
    monkeypatch.setattr(HostedSessionRuntime, "start", AsyncMock())
    auth = {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40}
    config = config_from_mapping(
        {
            "auth": {**auth, "api_keys_enabled": True},
            "profiles": {"directory": str(tmp_path)},
            "sessions": [SESSION],
        }
    )
    with TestClient(create_server_app(config, api_only=True), headers=ADMIN) as client:
        yield client


@pytest.mark.parametrize(("method", "path", "others", "field", "word"), FIELDS)
def test_only_the_word_itself_is_taken(
    client: TestClient, method: str, path: str, others: dict[str, Any], field: str, word: str
) -> None:
    for near in (f" {word}", f"{word}\n", word.upper()):
        refused = client.request(method, path, json={**others, field: near})
        assert refused.status_code in {400, 422}, (near, refused.text)
    taken = client.request(method, path, json={**others, field: word})
    assert taken.status_code not in {400, 422}, taken.text


@pytest.mark.parametrize("scope", [" admin", "admin\n", "ADMIN", ""])
def test_a_key_names_its_roles_exactly(client: TestClient, scope: str) -> None:
    answer = client.post("/api/keys", json={"name": "k", "scopes": ["viewer", scope]})
    said = f"invalid role scopes: {scope} (allowed: admin, operator, viewer)"
    assert (answer.status_code, answer.json()) == (422, {"detail": said})
    assert client.post("/api/keys", json={"name": "k", "scopes": ["viewer", "admin"]}).status_code == 200


def test_the_kind_of_a_tunnel_is_kept_as_it_was_said(client: TestClient) -> None:
    """There is no fixed set of these; only the word itself opens the page for HTTP."""
    said = {kind: client.post("/api/tunnels", json={"tunnel_type": kind}).json() for kind in (" http", "http")}
    assert [answer["tunnel_type"] for answer in said.values()] == [" http", "http"]
