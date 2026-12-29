#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What may name a session: every id that can be created can be addressed by every route."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
from urllib.parse import quote

import pytest
from pydantic import ValidationError
from starlette.testclient import TestClient

from provide.uterm.server import app as server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.config_schema_session import SessionDefinition

_IDS = ["s1", "a_b-c", "a" * 65, "a" * 200, "späher", "日本", "٣", "ª", "Ⅷ", "é" * 100]
#: Letters with a mark of their own, and numbers that are no digits.
_NO_IDS = ["", "a.b", "a b", "a/b", "a\u0301", "नमस्ते", "²", "a½", "①", "a" * 201, "é" * 101]


@pytest.fixture
def client(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Iterator[TestClient]:
    monkeypatch.setattr(server_app, "_validate_frontend_assets", lambda *_a, **_k: None)
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": [],
            "recording": {"directory": str(tmp_path)},
        }
    )
    with TestClient(server_app.create_server_app(config)) as client:
        client.headers.update({"x-uterm-principal": "admin1", "x-uterm-role": "admin"})
        yield client


@pytest.mark.parametrize("session_id", _IDS)
def test_what_is_created_is_addressed(client: TestClient, session_id: str) -> None:
    made = client.post("/api/sessions", json={"session_id": session_id, "connector_type": "shell", "auto_start": False})
    assert made.status_code == 200, made.text
    path = quote(session_id)
    # One of each kind: a shared route, a route of the server alone, the hub's, a page.
    assert client.get(f"/api/sessions/{path}").json()["session_id"] == session_id
    assert client.patch(f"/api/sessions/{path}", json={"display_name": "n"}).json()["display_name"] == "n"
    assert client.get(f"/api/previous-sessions/{path}").json()["detail"] == f"unknown previous session: {session_id}"
    assert client.post(f"/worker/{path}/input_mode", json={"input_mode": "open"}).status_code in {200, 404}
    assert client.get(f"/app/session/{path}").status_code == 200
    assert client.delete(f"/api/sessions/{path}").status_code == 200
    assert client.get(f"/api/sessions/{path}").status_code == 404


@pytest.mark.parametrize("session_id", _NO_IDS)
def test_what_no_route_addresses_is_not_created(client: TestClient, session_id: str) -> None:
    refused = client.post("/api/sessions", json={"session_id": session_id, "connector_type": "shell"})
    assert refused.status_code == 422
    assert refused.json()["detail"].startswith("session_id must ")
    with pytest.raises(ValidationError, match="session_id "):
        SessionDefinition(session_id=session_id)
    members = {"group_id": "g1", "worker_ids": [session_id]}
    assert client.post("/api/fanout/groups", json=members).status_code == 422
