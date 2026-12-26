#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A route that reads its body itself takes what the ones take that have the framework read it.

A page elsewhere can have a browser send a form or plain text without asking, so
what is not called JSON is not taken for it. And a body that nobody can read is
not an empty one, which would click at the corner of somebody's screen.
"""

from __future__ import annotations

import asyncio
import json
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from fastapi.testclient import TestClient

from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.capture_state import CaptureStateStore

from .previous_sessions_helpers import PUBLIC, capture_definition, end_session

ROOT = {"x-uterm-principal": "root", "x-uterm-role": "admin", "x-uterm-tenant": "acme"}
JSON = "application/json"
SENTENCE = {"detail": "request body must be a JSON object"}
SHORT = {"detail": "invalid request body"}
TARGET = {"detail": {"code": "graphical_target_invalid", "message": "invalid request body"}}
PAM = {"error": "invalid_json"}
NOT_TEXT = {"detail": "There was an error parsing the body"}

# Every route that reads its body by hand: a body it takes, and what it says to one that is none.
DOORS: dict[str, tuple[str, str, dict[str, Any], int, dict[str, Any]]] = {
    "group": ("POST", "/api/fanout/groups", {"name": "g", "worker_ids": ["s1"]}, 422, SENTENCE),
    "send": ("POST", "/api/fanout/groups/{group}/send", {"data": "x"}, 422, SENTENCE),
    "grant": ("POST", "/api/fanout/groups/{group}/grants", {"grantee": "bob"}, 422, SENTENCE),
    "target": ("POST", "/api/graphical-targets", {"endpoint": "192.0.2.1:5900"}, 422, TARGET),
    "target changed": ("PUT", "/api/graphical-targets/{target}", {"endpoint": "192.0.2.1:5901"}, 422, TARGET),
    "attach": ("POST", "/worker/s1/gui/attach", {"target_id": "none"}, 422, SENTENCE),
    "click": ("POST", "/worker/s1/hijack/{lease}/gui/click", {"x": 1, "y": 1}, 422, SENTENCE),
    "type": ("POST", "/worker/s1/hijack/{lease}/gui/type", {"text": "x"}, 422, SENTENCE),
    "key": ("POST", "/worker/s1/hijack/{lease}/gui/key", {"key_name": "Enter"}, 422, SENTENCE),
    "drag": ("POST", "/worker/s1/hijack/{lease}/gui/drag", {"end_x": 1}, 422, SENTENCE),
    "login": ("POST", "/api/pam-events", {"event": "open", "username": "ada", "tty": "/dev/pts/1"}, 400, PAM),
    "ended session": ("PATCH", f"/api/previous-sessions/{PUBLIC}", {"owner": "bob"}, 422, SHORT),
    "viewers": ("POST", "/api/sessions/s1/viewers/revoke", {"subject": "share:s1:a"}, 422, SHORT),
}


class _Server:
    def __init__(self, client: TestClient) -> None:
        self.client = client
        self.console = MagicMock()
        app: Any = client.app
        assert client.portal is not None
        call = client.portal.call
        session = {"session_id": "s1", "auto_start": False}
        assert client.post("/api/sessions", json=session, headers=ROOT).is_success
        call(app.state.uterm_hub.register_worker, "s1", AsyncMock())
        self.names = {
            "{group}": self._made("/api/fanout/groups", DOORS["group"][2], "group_id"),
            "{target}": self._made("/api/graphical-targets", DOORS["target"][2], "target_id"),
            "{lease}": self._made("/worker/s1/hijack/acquire", {}, "hijack_id"),
        }
        app.state.uterm_hub.registry.get("s1").graphical_session = self.console

    def _made(self, path: str, body: dict[str, Any], key: str) -> str:
        answer = self.client.post(path, json=body, headers=ROOT)
        assert answer.is_success, answer.text
        return str(answer.json()[key])

    def ask(self, door: str, body: bytes | None = None, kind: str | None = JSON) -> tuple[int, Any]:
        method, path, good, *_ = DOORS[door]
        text = json.dumps(good)
        for name, value in self.names.items():
            path, text = path.replace(name, value), text.replace(name, value)
        headers = ROOT if kind is None else {**ROOT, "content-type": kind}
        answer = self.client.request(method, path, content=text.encode() if body is None else body, headers=headers)
        return answer.status_code, None if answer.status_code == 204 else answer.json()


@pytest.fixture
def server(tmp_path: Path) -> Iterator[_Server]:
    config = default_server_config()
    config.sessions = []
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.recording.directory = tmp_path / "recordings"
    config.session_persistence.previous_keep_days = 7
    config.session_persistence.state_dir = tmp_path / "ended"
    store = CaptureStateStore(tmp_path / "ended", persist=False, keep_days=7, scrollback_lines=100)
    ended = capture_definition(PUBLIC, "bob", "public").model_copy(update={"tenant_id": "acme"})
    asyncio.run(end_session(store, ended, "a screen", time.time() - 5))
    with TestClient(create_server_app(config, api_only=True)) as client:
        yield _Server(client)


@pytest.mark.parametrize("door", DOORS)
@pytest.mark.parametrize("kind", [JSON, "Application/JSON; charset=utf-8", "application/problem+json"])
def test_json_is_read_whatever_kind_it_is(server: _Server, door: str, kind: str) -> None:
    status, said = server.ask(door, kind=kind)
    # There is no such target to attach to; the body was read.
    assert status == {"attach": 404, "grant": 204, "target": 201}.get(door, 200), said


@pytest.mark.parametrize("door", DOORS)
@pytest.mark.parametrize(
    "kind",
    [None, "", "text/plain", "text/json", "application/x-www-form-urlencoded", "application/jsonp", "json", "x"],
)
def test_what_is_not_called_json_is_none(server: _Server, door: str, kind: str | None) -> None:
    assert server.ask(door, kind=kind) == DOORS[door][3:]
    server.console.inject_pointer.assert_not_called()
    server.console.inject_key.assert_not_called()


@pytest.mark.parametrize("door", DOORS)
@pytest.mark.parametrize("body", [b"[]", b'"x"', b"0", b"false", b"{", b"{} x"])
def test_what_is_no_object_is_none_either(server: _Server, door: str, body: bytes) -> None:
    assert server.ask(door, body) == DOORS[door][3:]
    server.console.inject_pointer.assert_not_called()
    server.console.inject_key.assert_not_called()


@pytest.mark.parametrize("door", [door for door in DOORS if door != "viewers"])
@pytest.mark.parametrize("body", [b"", b" \n", b"null"])
def test_neither_is_nothing(server: _Server, door: str, body: bytes) -> None:
    assert server.ask(door, body) == DOORS[door][3:]
    server.console.inject_pointer.assert_not_called()


@pytest.mark.parametrize("kind", [None, "text/plain"])
@pytest.mark.parametrize("body", [b"", b" \n"])
def test_nobody_in_particular_means_every_viewer(server: _Server, body: bytes, kind: str | None) -> None:
    assert server.ask("viewers", body, kind)[0] == 200


@pytest.mark.parametrize("door", [door for door in DOORS if door != "viewers"])
def test_the_mark_that_some_programs_put_before_a_text(server: _Server, door: str) -> None:
    """The framework skips it, and so does every route but the one that every port has read strictly."""
    status, said = server.ask(door, b"\xef\xbb\xbf{}")
    assert (status, said) == server.ask(door, b"{}")
    assert (status, said) != DOORS[door][3:]


@pytest.mark.parametrize("door", DOORS)
def test_bytes_that_are_no_text_are_another_mistake(server: _Server, door: str) -> None:
    assert server.ask(door, b'{"a":"\xff"}') == (400, NOT_TEXT)


@pytest.mark.parametrize(
    ("door", "body", "field"),
    [
        ("group", {"worker_ids": ["s1"]}, "name"),
        ("group", {"worker_ids": ["s1"], "name": ""}, "name"),
        ("group", {"name": "g"}, "worker_ids"),
        ("group", {"name": "g", "worker_ids": []}, "worker_ids"),
        ("send", {}, "data"),
        ("grant", {}, "grantee"),
        ("grant", {"grantee": ""}, "grantee"),
    ],
)
def test_a_group_is_asked_for_nothing_in_particular(
    server: _Server, door: str, body: dict[str, Any], field: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nothing is done, and nothing is said to have been done."""
    app: Any = server.client.app
    controller = app.state.uterm_hub.fan_out_controller
    audit, done = MagicMock(), AsyncMock()
    monkeypatch.setattr("provide.uterm.server.bridge.fanout._routes.audit_event", audit)
    for name in ("create_group", "send", "grant_access"):
        monkeypatch.setattr(controller, name, done)
    assert server.ask(door, json.dumps(body).encode()) == (422, {"detail": f"{field} is required"})
    done.assert_not_called()
    audit.assert_not_called()


def test_a_group_may_be_sent_nothing(server: _Server) -> None:
    """Which shows what its sessions say of themselves."""
    status, said = server.ask("send", b'{"data": "", "quiesce_ms": 0, "max_response_ms": 0}')
    assert (status, said["command"]) == (200, "")


@pytest.mark.parametrize("body", [{}, {"label": ""}, {"label": "  "}])
def test_an_annotation_without_a_label(server: _Server, body: dict[str, Any]) -> None:
    answer = server.client.post("/api/sessions/s1/annotate", json=body, headers=ROOT)
    assert (answer.status_code, answer.json()) == (422, {"detail": "label is required"})
