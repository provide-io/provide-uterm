#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A resume token outlives the server that gave it out, if its session does."""

from __future__ import annotations

import time
from typing import TYPE_CHECKING, Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.client import connect_test_ws
from provide.uterm.server import create_server_app
from provide.uterm.server.config import config_from_mapping

if TYPE_CHECKING:
    from collections.abc import Callable
    from pathlib import Path

pytestmark = pytest.mark.timeout(20)

SESSION = {"session_id": "s1", "display_name": "S", "connector_type": "shell", "auto_start": False}


def _until(ws: Any, kind: str) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    before = []
    while (frame := ws.receive_json())["type"] != kind:
        before.append(frame)
    return frame, before


def _resumed(client: TestClient, token: str) -> bool:
    with connect_test_ws(client, "/ws/browser/s1/term") as ws:
        _until(ws, "hijack_state")
        ws.send_json({"type": "resume", "token": token})
        ws.send_json({"type": "ping"})
        return any(frame["type"] == "hello" and frame["resumed"] for frame in _until(ws, "pong")[1])


def _token(client: TestClient) -> str:
    with connect_test_ws(client, "/ws/browser/s1/term") as ws:
        token: str = _until(ws, "hello")[0]["resume_token"]
    return token


@pytest.fixture
def server(tmp_path: Path) -> Callable[..., TestClient]:
    def begin(*sessions: dict[str, Any]) -> TestClient:
        config = config_from_mapping(
            {
                "auth": {"mode": "header", "header_mode_acknowledged": True},
                "control_plane": {"backend": "sqlite", "database_url": str(tmp_path / "plane.db")},
                "sessions": list(sessions),
            }
        )
        config.auth.worker_bearer_token = "worker-token-of-the-restart-tests"  # pragma: allowlist secret
        return TestClient(create_server_app(config, api_only=True))

    return begin


def test_a_session_of_the_configuration_is_still_the_same_one(server: Callable[..., TestClient]) -> None:
    with server(SESSION) as client:
        token = _token(client)
    time.sleep(0.01)
    with server(SESSION) as client:
        # Whatever is changed of it, it stays the session of the configuration.
        assert client.patch("/api/sessions/s1", json={"display_name": "T"}).status_code == 200
        assert _resumed(client, token)
        assert not _resumed(client, token)


def test_one_that_was_created_since_is_another(server: Callable[..., TestClient]) -> None:
    with server(SESSION) as client:
        token = _token(client)
    time.sleep(0.01)
    with server(SESSION) as client:
        assert client.delete("/api/sessions/s1").status_code == 200
        assert client.post("/api/sessions", json=SESSION).status_code == 200
        assert not _resumed(client, token)
    with server() as client:
        assert client.post("/api/sessions", json=SESSION).status_code == 200
        assert not _resumed(client, token)
