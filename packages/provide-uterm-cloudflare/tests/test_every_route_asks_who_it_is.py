#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every route and socket of the Worker and its Durable Object, called by nobody.

The Worker answers the API and the pages itself and hands the rest on, and the
Durable Object asks again. What is public is listed here; nothing else is.
"""

from __future__ import annotations

import re
import sys
from types import ModuleType, SimpleNamespace
from unittest.mock import AsyncMock, MagicMock

import pytest
from cf_js_values import JsNull
from cf_tokens import JWKS_URL
from provide.uterm.api_routes import API_ROUTES, RouteScope
from provide.uterm.cloudflare.entry import Default
from provide.uterm.cloudflare.entry.registry import _NATIVE_DO_ROUTE_PATTERNS
from test_browser_ws_visibility import _make_runtime_with_token, _Req

#: What the Worker answers a caller without credentials, other than 401.
PUBLIC = {
    # A probe has none. It tells that the Worker is up.
    ("GET", "/api/health"): 200,
    # Where an invite is redeemed; without one there is nothing to be had.
    ("GET", "/s/s1"): 404,
    # The scripts and styles of the pages; there are no such files.
    ("GET", "/assets/nothing.js"): 404,
    ("GET", "/nothing.js"): 404,
}
PAGES = ["/", "/app", "/app/", "/app/connect", "/app/connect/"]
SESSION_PAGES = [f"/app/{kind}/s1" for kind in ("session", "operator", "replay", "inspect")]
LIFECYCLE = [f"/api/lifecycle/{name}" for name in ("capabilities", "browser-quota", "governance", "anything")]

#: One path for each pattern that is handed on to the Durable Object, and what
#: it answers: a socket that is no person's has a token of its own to be refused.
HANDED_ON = {
    ("GET", "/ws/browser/s1/term"): 401,
    ("GET", "/ws/worker/s1/term"): 403,
    ("GET", "/ws/raw/s1/term"): 403,
    ("GET", "/tunnel/s1"): 403,
    ("POST", "/worker/s1/hijack/acquire"): 401,
    ("POST", "/worker/s1/input_mode"): 401,
    ("POST", "/worker/s1/disconnect_worker"): 401,
}
STRANGERS: dict[str, dict[str, str]] = {
    "nothing": {},
    "a made-up token": {"Authorization": "Bearer nobody.knows.it"},
    "a made-up cookie": {"Cookie": "CF_Authorization=nobody.knows.it; uterm_tunnel_s1=x"},
}


def _api(scopes: set[RouteScope]) -> list[tuple[str, str]]:
    return [
        (route.method.value, re.sub(r"\{[^}]*\}", "s1", route.template))
        for route in API_ROUTES
        if route.scope in scopes
    ]


@pytest.mark.parametrize("stranger", STRANGERS)
async def test_the_worker_lets_a_stranger_have_only_what_is_listed(stranger: str) -> None:
    durable_object = AsyncMock()
    env = SimpleNamespace(
        AUTH_MODE="jwt",
        JWT_JWKS_URL=JWKS_URL,
        WORKER_BEARER_TOKEN="w" * 40,
        SESSION_RUNTIME=SimpleNamespace(idFromName=lambda name: name, get=lambda _id: durable_object),
        SESSION_REGISTRY=SimpleNamespace(get=AsyncMock(return_value=JsNull())),
    )
    worker = Default()
    worker.env = env
    asked = [*PUBLIC, *_api(set(RouteScope)), *(("GET", path) for path in [*PAGES, *SESSION_PAGES, *LIFECYCLE])]
    answers = {}
    for method, path in asked:
        response = await worker.fetch(
            _Req(f"https://example.invalid{path}", method=method, headers=dict(STRANGERS[stranger]))
        )
        answers[method, path] = response.status

    assert {route: status for route, status in answers.items() if status != 401} == PUBLIC
    durable_object.fetch.assert_not_awaited()


@pytest.mark.parametrize("stranger", STRANGERS)
async def test_the_durable_object_lets_a_stranger_have_nothing(monkeypatch: pytest.MonkeyPatch, stranger: str) -> None:
    monkeypatch.setitem(sys.modules, "js", MagicMock(spec=ModuleType))
    runtime = _make_runtime_with_token(mode="jwt")
    asked = {**dict.fromkeys([*_api({RouteScope.SESSION}), ("GET", "/api/health")], 401), **HANDED_ON}
    answers = {}
    for method, path in asked:
        headers = dict(STRANGERS[stranger])
        if path.startswith(("/ws/", "/tunnel/")):
            headers["Upgrade"] = "websocket"
        response = await runtime.fetch(_Req(f"https://example.invalid{path}", method=method, headers=headers))
        answers[method, path] = response.status

    assert answers == asked


def test_there_is_a_path_for_every_pattern_that_is_handed_on() -> None:
    for pattern in _NATIVE_DO_ROUTE_PATTERNS:
        assert any(pattern.match(path) for _method, path in HANDED_ON), pattern.pattern
