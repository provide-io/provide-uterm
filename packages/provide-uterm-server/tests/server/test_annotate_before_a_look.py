#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session is annotated whether or not anybody has looked at it before."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path

import pytest
from starlette.testclient import TestClient

from provide.uterm.server import app as server_app
from provide.uterm.server.config import config_from_mapping


@pytest.fixture
def client(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Iterator[TestClient]:
    monkeypatch.setattr(server_app, "_validate_frontend_assets", lambda *_a, **_k: None)
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": [{"session_id": "s1", "connector_type": "shell", "auto_start": False}],
            "recording": {"directory": str(tmp_path)},
        }
    )
    with TestClient(server_app.create_server_app(config), raise_server_exceptions=False) as client:
        client.headers.update({"x-uterm-principal": "admin1", "x-uterm-role": "admin"})
        yield client


def test_a_session_nobody_has_looked_at_yet_is_annotated(client: TestClient) -> None:
    said = client.post("/api/sessions/s1/annotate", json={"label": "deploy"})
    assert said.status_code == 200, said.text
    assert client.get("/api/sessions/s1").status_code == 200
    again = client.post("/api/sessions/s1/annotate", json={"label": "deploy"})
    assert again.json().keys() == said.json().keys()
    assert again.json()["seq"] == said.json()["seq"]
