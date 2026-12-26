#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A test that serves one app on two event loops at once is refused."""

from __future__ import annotations

import runpy
from pathlib import Path
from typing import TYPE_CHECKING

import pytest
from starlette.applications import Starlette
from starlette.responses import PlainTextResponse
from starlette.routing import Route, WebSocketRoute
from starlette.testclient import TestClient

if TYPE_CHECKING:
    from starlette.requests import Request
    from starlette.websockets import WebSocket

ROOT = Path(__file__).resolve().parents[2]
_module = runpy.run_path(str(ROOT / "scripts" / "one_loop_per_app.py"))
one_loop_per_app = _module["one_loop_per_app"]
TwoLoopsError = _module["TwoLoopsError"]


async def _socket(websocket: WebSocket) -> None:
    await websocket.accept()
    await websocket.receive()


async def _page(_request: Request) -> PlainTextResponse:
    return PlainTextResponse("page")


@pytest.fixture
def app() -> Starlette:
    return Starlette(routes=[WebSocketRoute("/ws", _socket), Route("/", _page)])


def test_a_second_socket_of_a_client_that_was_not_entered(app: Starlette) -> None:
    client = TestClient(app)
    with client.websocket_connect("/ws"), pytest.raises(TwoLoopsError), client.websocket_connect("/ws"):
        pass


def test_a_request_while_a_socket_is_open(app: Starlette) -> None:
    client = TestClient(app)
    with client.websocket_connect("/ws"), pytest.raises(TwoLoopsError):
        client.get("/")


@pytest.mark.parametrize("entered_first", [True, False])
def test_another_client_of_the_same_app(app: Starlette, entered_first: bool) -> None:
    first = TestClient(app) if entered_first else TestClient(app).websocket_connect("/ws")
    with first, pytest.raises(TwoLoopsError), TestClient(app):
        pass
    # And what was refused is not counted as open.
    assert TestClient(app).get("/").text == "page"


def test_an_entered_client_serves_all_on_one_loop(app: Starlette) -> None:
    with TestClient(app) as client, client.websocket_connect("/ws"), client.websocket_connect("/ws"):
        assert client.get("/").text == "page"


def test_one_after_the_other_and_two_apps_are_as_before(app: Starlette) -> None:
    client, other = TestClient(app), TestClient(Starlette(routes=app.routes))
    for _ in range(2):
        with client.websocket_connect("/ws"):
            assert other.get("/").text == "page"
    assert client.get("/").text == "page"


@pytest.mark.parametrize(
    "conftest",
    [
        "packages/provide-uterm/conftest.py",
        "packages/provide-uterm-platform/tests/conftest.py",
        "packages/provide-uterm-server/tests/conftest.py",
    ],
)
def test_the_suites_that_open_sockets_use_it(conftest: str) -> None:
    assert '["one_loop_per_app"]' in (ROOT / conftest).read_text(encoding="utf-8")
