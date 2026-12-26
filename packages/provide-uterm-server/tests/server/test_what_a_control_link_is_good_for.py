#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A tunnel's link is for the terminal of its session, and never for the session itself.

A share link shows the terminal and a control link drives it. Managing the
session, which includes sending its output elsewhere, is judged by the caller's
own sign-in: a link neither adds to that nor takes from it.
"""

from __future__ import annotations

import contextlib
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, patch

import pytest
from starlette.testclient import TestClient

from provide.uterm.client import connect_test_ws
from provide.uterm.server import app as server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.tunnel.token_hash import hash_token

LINKS = {name: {"cookie": f"uterm_tunnel_s1={name}"} for name in ("share", "control")}


def _signed_in(role: str, name: str) -> dict[str, str]:
    return {"x-uterm-principal": name, "x-uterm-role": role}


STRANGERS = {"a viewer": _signed_in("viewer", "bob"), "an operator": _signed_in("operator", "bob")}
NOBODY = {"no sign-in": {}, **STRANGERS}
ADMIN = _signed_in("admin", "carol")
MANAGERS = {"the owner": _signed_in("operator", "alice"), "an admin": ADMIN}
MANAGES: list[tuple[str, str, Any]] = [
    ("PATCH", "", {"visibility": "public"}),
    ("PATCH", "", {"owner": "bob"}),
    ("DELETE", "", None),
    ("POST", "/connect", None),
    ("POST", "/disconnect", None),
    ("POST", "/restart", None),
    ("POST", "/clear", None),
    ("POST", "/annotate", {"label": "x"}),
    ("POST", "/analyze", None),
    ("GET", "/webhooks", None),
    ("POST", "/webhooks", {"url": "https://8.8.8.8/hook"}),
    ("DELETE", "/webhooks/w1", None),
    ("POST", "/viewers/revoke", None),
]
_ROUTE_IDS = [f"{method} {path} {body or ''}".strip() for method, path, body in MANAGES]


@contextlib.contextmanager
def _server(directory: Path) -> Iterator[TestClient]:
    """A server with a private session of alice's that is shared by a tunnel, and one that is not."""
    sessions = [
        {"session_id": sid, "connector_type": "shell", "auto_start": False, "visibility": "private", "owner": "alice"}
        for sid in ("s1", "s2")
    ]
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": sessions,
            "recording": {"directory": str(directory), "enabled_by_default": True},
        }
    )
    with patch.object(server_app, "_validate_frontend_assets"):
        app = server_app.create_server_app(config)
    # Nothing is started: that would connect to whatever listens on the port.
    app.state.uterm_tunnel_tokens["s1"] = {f"{name}_token_hash": hash_token(name) for name in LINKS}
    no_start = patch("provide.uterm.server.runtime.HostedSessionRuntime.start", AsyncMock())
    with no_start, TestClient(app, raise_server_exceptions=False) as client:
        for ours in ("authorization", "x-uterm-principal", "x-uterm-role"):  # of the tests' admin
            client.headers.pop(ours, None)
        client.portal.call(app.state.uterm_hub.register_worker, "s1", AsyncMock())  # type: ignore[union-attr]
        yield client


@pytest.fixture
def client(tmp_path: Path) -> Iterator[TestClient]:
    with _server(tmp_path) as client:
        yield client


def _ask(client: TestClient, route: tuple[str, str, Any], who: dict[str, str]) -> tuple[int, Any]:
    method, path, body = route
    answer = client.request(method, f"/api/sessions/s1{path}", json=body, headers=who)
    return answer.status_code, answer.json().get("detail")


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
@pytest.mark.parametrize("link", LINKS.values(), ids=LINKS)
@pytest.mark.parametrize("route", MANAGES, ids=_ROUTE_IDS)
def test_a_link_manages_nothing(
    client: TestClient, route: tuple[str, str, Any], link: dict[str, str], who: dict[str, str]
) -> None:
    before = client.get("/api/sessions/s1", headers=ADMIN).json()
    assert _ask(client, route, {**link, **who})[0] == 403
    assert client.get("/api/sessions/s1", headers=ADMIN).json() == before
    assert client.get("/api/sessions/s1/webhooks", headers=ADMIN).json()["webhooks"] == []


@pytest.mark.parametrize("link", LINKS.values(), ids=LINKS)
@pytest.mark.parametrize("who", MANAGERS.values(), ids=MANAGERS)
@pytest.mark.parametrize("route", MANAGES, ids=_ROUTE_IDS)
def test_a_link_takes_nothing_from_who_manages_the_session(
    tmp_path: Path, route: tuple[str, str, Any], who: dict[str, str], link: dict[str, str]
) -> None:
    with _server(tmp_path / "a") as client:
        without = _ask(client, route, who)
    with _server(tmp_path / "b") as client:
        assert _ask(client, route, {**link, **who}) == without
    # An owner whose role is operator neither deletes nor gives away his session.
    assert (without[0] == 403) is (who is MANAGERS["the owner"] and route in (MANAGES[1], MANAGES[2]))


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
def test_a_control_link_drives_the_terminal(client: TestClient, who: dict[str, str]) -> None:
    guest = {**LINKS["control"], **who}
    lease = client.post("/worker/s1/hijack/acquire", json={"owner": "me"}, headers=guest)
    assert lease.status_code == 200, lease.text
    base = f"/worker/s1/hijack/{lease.json()['hijack_id']}"
    for what, body in (("send", {"keys": "ls\r"}), ("step", {}), ("heartbeat", {}), ("release", {})):
        answer = client.post(f"{base}/{what}", json=body, headers=guest)
        assert answer.status_code == 200, (what, answer.text)
    for mode in ("open", "hijack"):
        assert _ask(client, ("POST", "/mode", {"input_mode": mode}), guest) == (200, None)


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
def test_a_share_link_does_not(client: TestClient, who: dict[str, str]) -> None:
    guest = {**LINKS["share"], **who}
    assert client.post("/worker/s1/hijack/acquire", json={"owner": "me"}, headers=guest).status_code == 403
    assert _ask(client, ("POST", "/mode", {"input_mode": "open"}), guest)[0] == 403


@pytest.mark.parametrize("link", LINKS.values(), ids=LINKS)
@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
def test_a_link_shows_its_own_session_only(client: TestClient, link: dict[str, str], who: dict[str, str]) -> None:
    guest = {**link, **who}
    for path in ("", "/snapshot", "/events", "/events/watch?timeout_ms=100"):
        assert client.get(f"/api/sessions/s1{path}", headers=guest).status_code == 200, path
        assert client.get(f"/api/sessions/s2{path}", headers=guest).status_code in (401, 403), path
    assert client.get("/app/session/s1", headers=guest).status_code == 200


#: The recording is more than what the terminal shows now. A share link never
#: opened it; whoever signed in as a stranger may read none of a private session.
@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
def test_the_recording_takes_a_control_link(client: TestClient, who: dict[str, str]) -> None:
    for path in ("/recording", "/recording/entries"):
        assert _status(client, path, {**LINKS["control"], **who}) == 200, path
        assert _status(client, path, {**LINKS["share"], **who}) == 403, path
        assert _status(client, path, {**LINKS["share"], **MANAGERS["the owner"]}) == 200, path


def _status(client: TestClient, path: str, who: dict[str, str]) -> int:
    return client.get(f"/api/sessions/s1{path}", headers=who).status_code


def _frame(socket: Any, kind: str) -> dict[str, Any]:
    while True:
        frame = socket.receive_json()
        if frame["type"] == kind:
            return dict(frame)


@pytest.mark.parametrize(
    ("link", "who", "role"),
    [
        ("share", {}, "viewer"),
        ("share", STRANGERS["a viewer"], "viewer"),
        ("share", STRANGERS["an operator"], "viewer"),
        ("share", MANAGERS["the owner"], "operator"),
        ("share", MANAGERS["an admin"], "admin"),
        ("control", {}, "admin"),
        ("control", STRANGERS["a viewer"], "admin"),
        ("control", MANAGERS["the owner"], "admin"),
    ],
)
def test_the_role_on_a_socket_is_the_higher_of_the_two(
    client: TestClient, link: str, who: dict[str, str], role: str
) -> None:
    with connect_test_ws(client, "/ws/browser/s1/term", headers={**LINKS[link], **who}) as socket:
        hello = _frame(socket, "hello")
    assert (hello["role"], hello["can_hijack"]) == (role, role == "admin")


def _group(client: TestClient) -> str:
    made = client.post("/api/fanout/groups", json={"name": "g", "worker_ids": ["s1"]}, headers=MANAGERS["an admin"])
    assert made.status_code == 200, made.text
    return str(made.json()["group_id"])


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
def test_a_link_is_no_way_to_other_resources(client: TestClient, who: dict[str, str]) -> None:
    """Neither to a fan-out over its socket nor to what is no session of this server now."""
    group = _group(client)
    guest = {**LINKS["control"], **who}
    with connect_test_ws(client, "/ws/browser/s1/term", headers=guest) as socket:
        socket.send_json({"type": "fanout_send", "group_id": group, "data": "x"})
        assert _frame(socket, "error")["message"] == "global admin role required"
    refused = 401 if not who else 403
    assert client.get("/api/fanout/groups", headers=guest).status_code == refused
    assert client.post("/api/tunnels/s1/tokens/rotate", headers=guest).status_code == refused
    assert client.delete("/api/tunnels/s1/tokens", headers=guest).status_code == refused
    assert client.post("/worker/s1/disconnect_worker", headers=guest).status_code == refused
    ended = client.get("/api/previous-sessions", headers=guest)
    assert ended.status_code == 401 if not who else ended.json() == {"sessions": []}


def test_what_somebody_acquires_by_a_link_is_theirs_if_they_signed_in(client: TestClient) -> None:
    bob = {**LINKS["control"], **STRANGERS["a viewer"]}

    def acquire() -> str:
        lease = client.post("/worker/s1/hijack/acquire", json={"owner": "me"}, headers=bob)
        return f"/worker/s1/hijack/{lease.json()['hijack_id']}/release"

    release = acquire()
    assert client.post(release, headers=LINKS["control"]).status_code == 403
    assert client.post(release, headers=bob).status_code == 200
    for manager in MANAGERS.values():
        assert client.post(acquire(), headers={**LINKS["control"], **manager}).status_code == 200
