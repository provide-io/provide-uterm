#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Only admins use ``ushell``, whoever owns such a session, whatever its visibility and by whichever way in.

Everybody else is answered what the server says of somebody else's private session.
"""

from __future__ import annotations

from contextlib import suppress
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock

import pytest
from fastapi.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from provide.uterm.client import connect_test_ws
from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config_schema_session import SessionDefinition
from provide.uterm.server.profiles import ConnectionProfile
from provide.uterm.server.runtime import HostedSessionRuntime
from provide.uterm.tunnel.token_hash import hash_token

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

USHELL, OTHERS = "one", "two"  # alice's ushell, which is public, and dave's private session
VIEWER = {"x-uterm-principal": "bob", "x-uterm-role": "viewer"}
OPERATOR = {"x-uterm-principal": "bob", "x-uterm-role": "operator"}
OWNER = {"x-uterm-principal": "alice", "x-uterm-role": "operator"}
ADMIN = {"x-uterm-principal": "carol", "x-uterm-role": "admin"}
CALLERS = {"nobody": {}, "a viewer": VIEWER, "an operator": OPERATOR, "the owner": OWNER}
LINKS = {f"{name} with a {link} link": (who, link) for name, who in CALLERS.items() for link in ("share", "control")}
EVERYBODY_ELSE = {**{name: (who, None) for name, who in CALLERS.items()}, **LINKS}

REQUESTS: list[tuple[str, str, Any]] = [
    *(("GET", f"/api/sessions/{{session}}{path}", None) for path in ("", "/snapshot", "/events", "/recording")),
    ("GET", "/api/sessions/{session}/recording/entries", None),
    ("GET", "/api/sessions/{session}/recording/download", None),
    ("GET", "/api/sessions/{session}/events/watch?timeout_ms=100", None),
    ("GET", "/api/sessions/{session}/events/stream", None),
    ("PATCH", "/api/sessions/{session}", {"display_name": "x"}),
    ("DELETE", "/api/sessions/{session}", None),
    *(
        ("POST", f"/api/sessions/{{session}}/{what}", {})
        for what in ("connect", "disconnect", "restart", "clear", "analyze", "annotate", "viewers/revoke")
    ),
    ("POST", "/api/sessions/{session}/mode", {"input_mode": "open"}),
    ("GET", "/api/sessions/{session}/webhooks", None),
    ("POST", "/api/sessions/{session}/webhooks", {"url": "https://8.8.8.8/hook"}),
    ("POST", "/api/tunnels/{session}/tokens/rotate", {}),
    ("DELETE", "/api/tunnels/{session}/tokens", None),
    ("POST", "/worker/{session}/hijack/acquire", {"owner": "me"}),
    ("POST", "/worker/{session}/hijack/{lease}/send", {"keys": "help\r"}),
    ("POST", "/worker/{session}/hijack/{lease}/step", {}),
    ("POST", "/worker/{session}/hijack/{lease}/heartbeat", {}),
    ("GET", "/worker/{session}/hijack/{lease}/snapshot", None),
    ("GET", "/worker/{session}/hijack/{lease}/events", None),
    ("POST", "/worker/{session}/hijack/{lease}/release", {}),
    ("POST", "/worker/{session}/input_mode", {"input_mode": "open"}),
    ("POST", "/worker/{session}/disconnect_worker", {}),
    ("POST", "/worker/{session}/gui/attach", {"target_id": "x"}),
    ("POST", "/api/fanout/groups", {"worker_ids": ["{session}"]}),
    *(("GET", f"/app/{page}/{{session}}", None) for page in ("session", "operator", "replay", "inspect")),
]


@pytest.fixture
def client(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[TestClient]:
    monkeypatch.setattr(HostedSessionRuntime, "start", AsyncMock())
    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "test-bearer-token-32-chars-long-x"
    config.profiles.directory = tmp_path / "profiles"
    config.recording.directory = tmp_path / "recordings"
    config.rest_acquire_rate_limit_per_sec = config.rest_send_rate_limit_per_sec = 1_000_000
    config.sessions = [
        SessionDefinition(
            session_id=USHELL, connector_type="ushell", auto_start=False, owner="alice", visibility="public"
        ),
        SessionDefinition(
            session_id=OTHERS, connector_type="shell", auto_start=False, owner="dave", visibility="private"
        ),
    ]
    app = create_server_app(config)
    app.state.uterm_tunnel_tokens[USHELL] = {f"{link}_token_hash": hash_token(link) for link in ("share", "control")}
    # The conftest signs every client in as an admin.
    with TestClient(app, raise_server_exceptions=False, headers={}) as client:
        client.headers.clear()
        for session in (USHELL, OTHERS):
            client.portal.call(app.state.uterm_hub.register_worker, session, AsyncMock())  # type: ignore[union-attr]
        yield client


def _asked(client: TestClient, session: str, method: str, path: str, body: Any, **caller: Any) -> tuple[int, Any]:
    lease = client.post(f"/worker/{session}/hijack/acquire", json={}, headers=ADMIN).json()["hijack_id"]
    try:
        if body == {"worker_ids": ["{session}"]}:
            body = {"worker_ids": [session]}
        answer = client.request(method, path.format(session=session, lease=lease), json=body, **caller)
        return answer.status_code, answer.text.replace(session, "SESSION")
    finally:
        client.post(f"/worker/{session}/hijack/{lease}/release", json={}, headers=ADMIN)


def _caller(who: dict[str, str], link: str | None) -> dict[str, Any]:
    return {"headers": {**who, **({"cookie": f"uterm_tunnel_{USHELL}={link}"} if link else {})}}


@pytest.mark.parametrize(("who", "link"), EVERYBODY_ELSE.values(), ids=EVERYBODY_ELSE)
def test_nobody_else_gets_anything_of_a_ushell(client: TestClient, who: dict[str, str], link: str | None) -> None:
    opened = {}
    for method, path, body in REQUESTS:
        answer = _asked(client, USHELL, method, path, body, **_caller(who, link))
        # What the same caller is told of a private session that he has no link to.
        expected = _asked(client, OTHERS, method, path, body, headers=who)
        assert expected[0] in {401, 403}
        if answer[0] != expected[0] and not (link and answer[0] == 403):
            opened[f"{method} {path}"] = answer
    assert opened == {}


@pytest.mark.parametrize(("who", "link"), EVERYBODY_ELSE.values(), ids=EVERYBODY_ELSE)
def test_nobody_else_gets_a_socket(client: TestClient, who: dict[str, str], link: str | None) -> None:
    hello = None
    with (
        suppress(WebSocketDisconnect),
        connect_test_ws(client, f"/ws/browser/{USHELL}/term", **_caller(who, link)) as socket,
    ):
        hello = socket.receive_json()
    assert hello is None


def test_an_admin_uses_it(client: TestClient) -> None:
    for method, path in (("GET", ""), ("GET", "/events"), ("POST", "/connect"), ("PATCH", "")):
        assert _asked(client, USHELL, method, f"/api/sessions/{{session}}{path}", {}, headers=ADMIN)[0] == 200
    with connect_test_ws(client, f"/ws/browser/{USHELL}/term", headers=ADMIN) as socket:
        assert socket.receive_json()["role"] == "admin"


@pytest.mark.parametrize("who", [VIEWER, OPERATOR, OWNER, ADMIN])
def test_a_listing_leaves_it_out(client: TestClient, who: dict[str, str]) -> None:
    listed = {one["session_id"] for one in client.get("/api/sessions", headers=who).json()}
    assert listed == ({OTHERS, USHELL} if who is ADMIN else set())


@pytest.mark.parametrize(
    ("path", "body"),
    [
        ("/api/sessions", {"session_id": "three", "connector_type": "ushell"}),
        ("/api/connect", {"connector_type": "ushell"}),
        ("/api/profiles", {"name": "mine", "connector_type": "ushell"}),
    ],
)
def test_only_an_admin_makes_one(client: TestClient, path: str, body: dict[str, Any]) -> None:
    for who in (VIEWER, OPERATOR, OWNER):
        answer = client.post(path, json=body, headers=who)
        assert (answer.status_code, answer.json()) == (403, {"detail": "insufficient privileges"})
    assert len(client.get("/api/sessions", headers=ADMIN).json()) == 2
    assert client.post(path, json=body, headers=ADMIN).status_code == 200


def test_one_spelled_with_blanks_is_as_little_for_others_and_nothing_to_an_admin(client: TestClient) -> None:
    body = {"connector_type": " ushell "}
    for who in (VIEWER, OPERATOR, OWNER):
        answer = client.post("/api/connect", json=body, headers=who)
        assert (answer.status_code, answer.json()) == (403, {"detail": "insufficient privileges"})
    assert client.post("/api/connect", json=body, headers=ADMIN).status_code == 422


def test_only_an_admin_uses_a_profile_of_one(client: TestClient) -> None:
    store = client.app.state.uterm_profile_store  # type: ignore[attr-defined]
    profile = ConnectionProfile(
        profile_id="profile-1",
        owner="alice",
        name="mine",
        connector_type="ushell",
        visibility="shared",
        created_at=1.0,
        updated_at=1.0,
    )
    client.portal.call(store.create_profile, profile)  # type: ignore[union-attr]
    for who in (VIEWER, OPERATOR, OWNER):
        assert client.get("/api/profiles", headers=who).json() == []
        for method, path in (("GET", ""), ("PUT", ""), ("POST", "/connect"), ("DELETE", "")):
            answer = client.request(method, f"/api/profiles/profile-1{path}", json={}, headers=who)
            assert (method, answer.status_code) == (method, 403)
    assert [one["name"] for one in client.get("/api/profiles", headers=ADMIN).json()] == ["mine"]
    assert client.post("/api/profiles/profile-1/connect", json={}, headers=ADMIN).status_code == 200


async def test_the_kind_of_a_session_cannot_be_changed(client: TestClient) -> None:
    client.patch(f"/api/sessions/{OTHERS}", json={"connector_type": "ushell"}, headers=ADMIN)
    assert client.get(f"/api/sessions/{OTHERS}", headers=ADMIN).json()["connector_type"] == "shell"


def test_a_group_that_an_admin_shares_does_not_open_it(client: TestClient) -> None:
    group = client.post("/api/fanout/groups", json={"name": "g", "worker_ids": [USHELL]}, headers=ADMIN).json()[
        "group_id"
    ]
    for who in ("alice", "bob"):
        client.post(f"/api/fanout/groups/{group}/grants", json={"grantee": who}, headers=ADMIN)
    for who in (OPERATOR, OWNER):
        answer = client.post(f"/api/fanout/groups/{group}/send", json={"data": "help\r"}, headers=who)
        assert answer.status_code == 403


@pytest.mark.parametrize(
    ("principal", "may"),
    [
        (Principal("carol", roles=frozenset({"admin"})), True),
        (Principal("carol", roles=frozenset({"admin"}), admin_session_scope=USHELL), False),
        (Principal("alice", roles=frozenset({"operator"})), False),
        (
            Principal("carol", roles=frozenset({"admin"}), link=Principal("share:one", roles=frozenset({"viewer"}))),
            True,
        ),
        (Principal("share:one", link=Principal("share:one", roles=frozenset({"admin"}))), False),
    ],
)
async def test_an_admin_is_who_signed_in_as_one(principal: Principal, may: bool) -> None:
    authz = AuthorizationService()
    session = SessionDefinition(session_id=USHELL, connector_type="ushell", owner="alice")
    profile = ConnectionProfile(
        profile_id="profile-1", owner="alice", name="mine", connector_type="ushell", created_at=1, updated_at=1
    )
    for connector_type, answer in (("ushell", may), (" ushell ", may), ("shell", True)):
        assert await authz.can_use_connector(principal, connector_type) is answer
    assert await authz.can_read_session(principal, session) is may
    assert await authz.can_read_recording(principal, session) is may
    assert await authz.can_mutate_session(principal, session, "session.control.update") is may
    assert await authz.can_drive_session(principal, session, "session.control.mode") is may
    assert await authz.can_read_profile(principal, profile) is may
    assert await authz.can_mutate_profile(principal, profile) is may
    assert await authz.resolve_browser_role(principal, session) == ("admin" if may else "viewer")
    assert await authz.is_owner(principal, session) is False


async def test_a_policy_engine_does_not_open_it() -> None:
    """It says who is an admin, and nothing it says of the session itself counts for anybody else."""
    engine = AsyncMock()
    engine.is_admin.return_value = False
    engine.resolve_browser_role.return_value = "admin"
    authz = AuthorizationService(engine)
    session = SessionDefinition(session_id=USHELL, connector_type="ushell", owner="alice")
    alice = Principal("alice", roles=frozenset({"admin"}))
    assert not await authz.can_read_session(alice, session)
    assert not await authz.is_owner(alice, session)
    assert await authz.resolve_browser_role(alice, session) == "viewer"
    engine.is_admin.return_value = True
    assert await authz.can_read_session(alice, session)
    assert await authz.is_owner(alice, session)
