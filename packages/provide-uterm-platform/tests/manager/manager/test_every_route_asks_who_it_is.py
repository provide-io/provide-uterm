#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every route and socket of the manager, called by nobody in particular.

None of them is public. A new one is found by walking the routes and not by remembering to write a test.
"""

from __future__ import annotations

import asyncio
import re
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig

#: A socket is refused by the code it is closed with, which a browser can read.
REFUSALS = {"WS": 4403}
STRANGERS: dict[str, dict[str, str]] = {
    "nothing": {},
    "a made-up token": {"Authorization": "Bearer nobody-knows-it"},
    "a made-up key": {"X-Api-Token": "nobody-knows-it"},
}


def _routes(app: Any) -> Iterator[tuple[str, str]]:
    """Every route of *app* as its method and its path, a socket as ``WS``."""
    for route in app.routes:
        contexts = getattr(route, "effective_route_contexts", None)
        for one in contexts() if contexts else [route]:
            one = one if getattr(one, "path", "") else one.starlette_route
            yield from ((method, one.path) for method in sorted(getattr(one, "methods", None) or ["WS"]))


def _app(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Any:
    monkeypatch.setenv("UTERM_MANAGER_API_TOKEN", "operator-token")
    monkeypatch.setenv("UTERM_MANAGER_WORKER_TOKEN", "worker-token")
    config = ManagerConfig(state_file=str(tmp_path / "state.json"), log_dir=str(tmp_path))
    return create_manager_app(config)[0]


def _socket(app: Any, path: str, headers: dict[str, str]) -> int:
    """The code *app* closes a socket with, or 101 if it leaves it to the caller."""
    told = [{"type": "websocket.connect"}, {"type": "websocket.disconnect", "code": 1000}]
    said: list[dict[str, Any]] = []

    async def receive() -> dict[str, Any]:
        return told.pop(0)

    async def send(message: dict[str, Any]) -> None:
        said.append(message)

    raw = [(name.lower().encode(), value.encode()) for name, value in headers.items()]
    scope = {"type": "websocket", "path": path, "query_string": b"token=nobody-knows-it", "headers": raw}
    asyncio.run(app(scope, receive, send))
    return next((message["code"] for message in said if message["type"] == "websocket.close"), 101)


def _answer(client: TestClient, method: str, path: str) -> int:
    path = re.sub(r"\{[^}]*\}", "a1", path)
    if method == "WS":
        return _socket(client.app, path, dict(client.headers))
    return client.request(method, path, json={}).status_code


@pytest.mark.parametrize("stranger", STRANGERS)
def test_only_what_is_listed_answers_a_stranger(monkeypatch: pytest.MonkeyPatch, tmp_path: Path, stranger: str) -> None:
    app = _app(monkeypatch, tmp_path)
    client = TestClient(app, headers=STRANGERS[stranger], follow_redirects=False, raise_server_exceptions=False)
    answers = {route: _answer(client, *route) for route in _routes(app)}

    assert answers == {(method, path): REFUSALS.get(method, 401) for method, path in answers}


def test_the_walk_misses_no_route(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    app = _app(monkeypatch, tmp_path)
    walked = set(_routes(app))
    described = {(method.upper(), path) for path, methods in app.openapi()["paths"].items() for method in methods}
    assert described <= walked
    assert {path for method, path in walked if method == "WS"} == {"/ws/mcp-client", "/ws/swarm"}
