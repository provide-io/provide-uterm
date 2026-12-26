#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A resume token is good for the person, or the link, that it was given to."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.client import connect_test_ws
from provide.uterm.server import create_server_app
from provide.uterm.server.config import config_from_mapping

if TYPE_CHECKING:
    from pathlib import Path

pytestmark = pytest.mark.timeout(20)

WORKER_TOKEN = "worker-token-of-the-tests"  # pragma: allowlist secret
ALICE = {"X-Uterm-Principal": "alice", "X-Uterm-Role": "admin", "X-Uterm-Tenant": "acme"}
BOB = ALICE | {"X-Uterm-Principal": "bob"}
NAMESAKE = ALICE | {"X-Uterm-Tenant": "globex"}
NOBODYS = {"X-Uterm-Principal": "alice", "X-Uterm-Role": "admin"}
#: Whoever is of another tenant may watch it.
SESSION = {
    "session_id": "s1",
    "connector_type": "shell",
    "auto_start": False,
    "visibility": "public",
    "tenant_id": "acme",
}


def _until(ws: Any, kind: str) -> list[dict[str, Any]]:
    frames = [ws.receive_json()]
    while frames[-1]["type"] != kind:
        frames.append(ws.receive_json())
    return frames


def _server(database: Path | None = None) -> TestClient:
    config: dict[str, Any] = {"auth": {"mode": "header", "header_mode_acknowledged": True}, "sessions": [SESSION]}
    if database is not None:
        config["control_plane"] = {"backend": "sqlite", "database_url": str(database)}
    loaded = config_from_mapping(config)
    loaded.auth.worker_bearer_token = WORKER_TOKEN
    return TestClient(create_server_app(loaded, api_only=True))


def _worker(client: TestClient) -> Any:
    return connect_test_ws(client, "/ws/worker/s1/term", headers={"Authorization": f"Bearer {WORKER_TOKEN}"})


def _token(client: TestClient, who: dict[str, str], *, hijack: bool = False) -> str:
    with connect_test_ws(client, "/ws/browser/s1/term", headers=who) as ws:
        token: str = _until(ws, "hijack_state")[0]["resume_token"]
        if hijack:
            ws.send_json({"type": "hijack_request"})
            assert _until(ws, "hijack_state")[-1]["owner"] == "me"
    return token


def _resumed(client: TestClient, who: dict[str, str], token: str) -> dict[str, Any] | None:
    """The hello for whoever took a session up again, or ``None``."""
    with connect_test_ws(client, "/ws/browser/s1/term", headers=who) as ws:
        _until(ws, "hijack_state")
        ws.send_json({"type": "resume", "token": token})
        ws.send_json({"type": "ping"})
        return next((frame for frame in _until(ws, "pong") if frame["type"] == "hello"), None)


@pytest.mark.parametrize("other", [BOB, NAMESAKE, NOBODYS], ids=["another", "a namesake", "of no tenant"])
def test_a_token_is_good_for_nobody_else_and_used_up(other: dict[str, str]) -> None:
    with _server() as client, _worker(client):
        token = _token(client, ALICE, hijack=True)
        assert _resumed(client, other, token) is None
        assert _resumed(client, ALICE, token) is None


def test_whoever_it_was_given_to_takes_the_hijack_back() -> None:
    with _server() as client, _worker(client):
        hello = _resumed(client, ALICE, _token(client, ALICE, hijack=True))
        assert hello is not None
        assert hello["hijacked_by_me"] is True
        # And the token of that hello is as good, for the same person alone.
        assert _resumed(client, BOB, hello["resume_token"]) is None


@pytest.mark.parametrize(("who", "good"), [(ALICE, True), (BOB, False)])
def test_whose_a_token_is_outlasts_the_server(tmp_path: Path, who: dict[str, str], good: bool) -> None:
    with _server(tmp_path / "plane.db") as client:
        token = _token(client, ALICE)
    with _server(tmp_path / "plane.db") as client:
        assert (_resumed(client, who, token) is not None) is good
