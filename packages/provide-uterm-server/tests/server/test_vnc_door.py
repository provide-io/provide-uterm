#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A lease alone does not open a console over the VNC socket: the caller has the rights to it too."""

from __future__ import annotations

import json
import time
from collections.abc import Iterator
from dataclasses import replace
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, patch

import pytest
from starlette.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.bridge.models import HijackSession
from provide.uterm.server.models import SessionDefinition
from provide.uterm.tunnel.token_hash import hash_token

HIJACK_ID = "00000000-0000-0000-0000-0000000000ab"
ATTACH, DRIVE = "graphical.session.attach", "session.control.hijack"
LET_IN = (1013, "upstream unavailable")
REFUSED = (1008, "insufficient privileges")


@pytest.fixture
def client() -> Iterator[TestClient]:
    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.sessions = [
        SessionDefinition(
            session_id="s1",
            connector_type="shell",
            auto_start=False,
            owner="alice",
            tenant_id="acme",
            visibility="private",
        )
    ]
    app = create_server_app(config, api_only=True)
    app.state.uterm_tunnel_tokens["s1"] = {"control_token_hash": hash_token("control")}
    app.state.uterm_hub.vnc_upstream_factory = AsyncMock(return_value=None)
    with TestClient(app) as opened:
        opened.headers.clear()
        assert opened.portal is not None
        for worker in ("s1", "stranger"):
            opened.portal.call(app.state.uterm_hub.register_worker, worker, AsyncMock())
        yield opened


def _knock(client: TestClient, subject: str, role: str, *, link: bool = False, worker: str = "s1") -> tuple[int, str]:
    """How the socket is closed for the holder of the lease, and that nothing is dialled for whoever is refused."""
    now = time.monotonic()
    hub: Any = client.app.state.uterm_hub  # type: ignore[attr-defined]
    hub.registry.get(worker).hijack_session = HijackSession(
        hijack_id=HIJACK_ID,
        owner="page",
        acquired_by=f"acme/{subject}",
        acquired_at=now,
        lease_expires_at=now + 600,
        last_heartbeat=now,
    )
    headers = {"x-uterm-principal": subject, "x-uterm-role": role, "x-uterm-tenant": "acme"}
    if link:
        headers["cookie"] = "uterm_tunnel_s1=control"
    with (
        pytest.raises(WebSocketDisconnect) as closed,
        client.websocket_connect(f"/worker/{worker}/hijack/{HIJACK_ID}/gui/vnc", headers=headers) as socket,
    ):
        socket.receive_text()
    result = (closed.value.code, closed.value.reason or "")
    assert hub.vnc_upstream_factory.called == (result == LET_IN)
    return result


def test_an_admin_is_let_in(client: TestClient) -> None:
    assert _knock(client, "root", "admin") == LET_IN


def test_a_lease_outlives_the_right_it_was_taken_by(client: TestClient) -> None:
    """Once an admin, or with a control link, and an operator without a say in the session now."""
    assert _knock(client, "root", "operator") == REFUSED


def test_an_operator_with_a_control_link(client: TestClient) -> None:
    assert _knock(client, "bob", "operator", link=True) == LET_IN


@pytest.mark.parametrize(
    ("scopes", "close"),
    [({DRIVE}, REFUSED), ({ATTACH}, REFUSED), ({ATTACH, DRIVE}, LET_IN)],
    ids=lambda value: str(sorted(value)) if isinstance(value, set) else str(value),
)
def test_scopes(client: TestClient, scopes: set[str], close: tuple[int, str]) -> None:
    signed_in = LocalIdentityProvider._principal_from_header_auth

    def narrowed(*args: Any) -> Any:
        return replace(signed_in(*args), scopes=frozenset(scopes))

    with patch.object(LocalIdentityProvider, "_principal_from_header_auth", narrowed):
        assert _knock(client, "root", "admin") == close


def test_a_session_that_the_server_does_not_know(client: TestClient) -> None:
    assert _knock(client, "root", "admin", worker="stranger") == REFUSED


@pytest.mark.parametrize(
    ("allowed", "close"),
    [({ATTACH, DRIVE}, LET_IN), ({DRIVE}, REFUSED), ({ATTACH}, REFUSED), (None, REFUSED)],
    ids=lambda value: str(sorted(value)) if isinstance(value, set) else str(value),
)
def test_a_policy_service(client: TestClient, allowed: set[str] | None, close: tuple[int, str]) -> None:
    """It is asked for both, with the session for the second, and its silence is a no."""
    asked = []

    async def send(_method: str, _url: str, *, content: bytes, **_: Any) -> Any:
        question = json.loads(content)
        asked.append((question["action"], question["context"]))
        if allowed is None:
            raise ConnectionError("no such service")
        return SimpleNamespace(status_code=200, json=lambda: {"allow": question["action"] in allowed})

    service = WebhookAuthorizationProvider("https://policy.example/decide")
    with (
        patch.object(client.app.state.uterm_authz, "_provider", service),  # type: ignore[attr-defined]
        patch("provide.uterm.server._http.send_checked", send),
    ):
        assert _knock(client, "root", "admin") == close
    questions = [(ATTACH, {}), (DRIVE, {"session_id": "s1"})]
    assert asked == (questions if allowed and ATTACH in allowed else questions[:1])


def test_a_policy_that_fails_has_not_said_yes(client: TestClient) -> None:
    broken = SimpleNamespace(has_capability=AsyncMock(side_effect=RuntimeError("out of order")))
    with patch.object(client.app.state.uterm_authz, "_provider", broken):  # type: ignore[attr-defined]
        assert _knock(client, "root", "admin") == REFUSED


def test_a_lease_that_ends_while_the_policy_is_asked(client: TestClient) -> None:
    hub: Any = client.app.state.uterm_hub  # type: ignore[attr-defined]

    async def slow(*_: Any) -> bool:
        hub.registry.get("s1").hijack_session = None
        return True

    with patch.object(AuthorizationService, "can_drive_session", slow):
        assert _knock(client, "root", "admin") == (1008, "invalid or expired hijack session")
