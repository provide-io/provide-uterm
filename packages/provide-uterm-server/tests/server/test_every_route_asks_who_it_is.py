#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every route and socket of the server, called by nobody in particular.

The route walk expects 401 except for explicitly public routes and the two
local ticket handlers, which refuse non-loopback callers with 403.
"""

from __future__ import annotations

import re
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock

import pytest
from starlette.routing import Mount
from starlette.testclient import TestClient, WebSocketDenialResponse

from provide.uterm.server import _http
from provide.uterm.server import app as server_app
from provide.uterm.server.config import config_from_mapping

#: What a caller without credentials is answered, and why it may be.
EXPECTED_EXCEPTIONS = {
    ("GET", "/auth/ticket"): 403,
    ("POST", "/auth/ticket"): 403,
    # The names and the shapes of the routes below, none of their data.
    ("GET", "/openapi.json"): 200,
    ("HEAD", "/openapi.json"): 200,
    ("GET", "/docs"): 200,
    ("HEAD", "/docs"): 200,
    ("GET", "/docs/oauth2-redirect"): 200,
    ("HEAD", "/docs/oauth2-redirect"): 200,
    ("GET", "/redoc"): 200,
    ("HEAD", "/redoc"): 200,
    # Probes have no credentials. They tell whether the server is up.
    ("GET", "/healthz"): 200,
    ("GET", "/readyz"): 200,
    ("GET", "/api/health"): 200,
    # Where an invite is redeemed: without one it leads to a page that asks.
    ("GET", "/s/{session_id}"): 302,
    # The scripts and styles of the pages; there is no such file.
    ("GET", "/_terminal/{path}"): 404,
}

_WORKER = "w" * 40
_KEY = "k" * 40
_IDP = {"webhook_idp_url": "https://idp.example/who", "webhook_idp_secret": _KEY}
MODES: dict[str, dict[str, Any]] = {
    "jwt": {},
    "dev_token": {},
    "header": {"header_mode_acknowledged": True},
    "api_key": {"api_keys_enabled": True},
    "webhook": {"identity_provider": "webhook", **_IDP},
}
#: Credentials that nobody handed out are none.
STRANGERS: dict[str, dict[str, str]] = {
    "nothing": {},
    "a made-up token": {"Authorization": "Bearer nobody.knows.it"},
    "a made-up key": {"X-Api-Key": "nobody-knows-it"},
    "made-up cookies": {"Cookie": "uterm_tunnel_s1=x; uterm_token=x; token=x"},
}


def _routes(app: Any) -> Iterator[tuple[str, str]]:
    """Every route of *app* as its method and its path, a socket as ``WS``."""
    for route in app.routes:
        contexts = getattr(route, "effective_route_contexts", None)
        for one in contexts() if contexts else [route]:
            one = one if getattr(one, "path", "") else one.starlette_route
            if isinstance(one, Mount):
                yield "GET", f"{one.path}/{{path}}"
            else:
                yield from ((method, one.path) for method in sorted(getattr(one, "methods", None) or ["WS"]))


def _app(monkeypatch: pytest.MonkeyPatch, tmp_path: Path, mode: str) -> Any:
    monkeypatch.setattr(server_app, "_validate_frontend_assets", lambda *_a, **_k: None)
    auth = {"mode": mode, "jwt_public_key_pem": _KEY, "worker_bearer_token": _WORKER, **MODES[mode]}
    monkeypatch.setattr(_http, "send_checked", AsyncMock(side_effect=OSError("no such host")))
    # Of a public session too the pages and the screen are for those who signed in.
    session = {"session_id": "s1", "connector_type": "shell", "auto_start": False, "visibility": "public"}
    config = {"auth": auth, "sessions": [session], "recording": {"directory": str(tmp_path)}}
    return server_app.create_server_app(config_from_mapping(config))


def _answer(client: TestClient, method: str, path: str) -> int:
    """The status of the refusal, or of the answer; 101 for a socket that opens."""
    path = re.sub(r"\{[^}]*\}", "s1", path)
    if method != "WS":
        return client.request(method, path, json={}).status_code
    try:
        with client.websocket_connect(path):
            return 101
    except WebSocketDenialResponse as refusal:
        return refusal.status_code


@pytest.mark.parametrize("stranger", STRANGERS)
@pytest.mark.parametrize("mode", MODES)
def test_only_what_is_listed_answers_a_stranger(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, mode: str, stranger: str
) -> None:
    app = _app(monkeypatch, tmp_path, mode)
    with TestClient(app, follow_redirects=False, raise_server_exceptions=False) as client:
        client.headers.clear()  # the conftest gives every client those of an admin
        client.headers.update(STRANGERS[stranger])
        answers = {route: _answer(client, *route) for route in _routes(app)}

    assert {route: status for route, status in answers.items() if status != 401} == EXPECTED_EXCEPTIONS


def test_the_walk_misses_no_route(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    app = _app(monkeypatch, tmp_path, "jwt")
    walked = set(_routes(app))
    described = {(method.upper(), path) for path, methods in app.openapi()["paths"].items() for method in methods}
    assert described <= walked
    sockets = {path for method, path in walked if method == "WS"}
    assert sockets == {
        "/tunnel/{worker_id}",
        "/worker/{worker_id}/hijack/{hijack_id}/gui/vnc",
        "/ws/browser/{worker_id}/term",
        "/ws/worker/{worker_id}/term",
    }
