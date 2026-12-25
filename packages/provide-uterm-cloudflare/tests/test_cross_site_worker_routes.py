#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What another site has somebody's browser do at the Worker's own routes.

The browser adds the cookie he signed in with to such a request. The session's
object looked for that, and the Worker did not where it answers itself.
"""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import ORIGIN, WORKER_BEARER, Registry, request, signed_in
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default

FOREIGN: tuple[dict[str, str], ...] = (
    {"Sec-Fetch-Site": "cross-site"},
    {"Origin": "https://evil.example"},
    {"Origin": "null"},
)
CHANGES = [
    ("POST", "/api/connect"),
    ("POST", "/api/sessions"),
    ("DELETE", "/api/sessions"),
    ("POST", "/api/tunnels"),
    ("DELETE", "/api/tunnels/t1/tokens"),
    ("POST", "/api/tunnels/t1/tokens/rotate"),
    ("POST", "/api/profiles"),
    ("PUT", "/api/profiles/p1"),
    ("DELETE", "/api/profiles/p1"),
    ("POST", "/api/pam-events"),
    ("PATCH", "/api/sessions/s1"),
    ("POST", "/worker/s1/hijack/acquire"),
]


async def _ask(method: str, path: str, headers: dict[str, str]) -> tuple[int, Any, Registry]:
    registry = Registry({"s1": {"session_id": "s1", "visibility": "public"}})
    woken: list[str] = []
    worker = Default(
        None,
        SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN=WORKER_BEARER,
            SESSION_REGISTRY=registry,
            SESSION_RUNTIME=SimpleNamespace(idFromName=lambda name: name, get=woken.append),
        ),
    )
    asked = request(path, method=method, body={}, headers={**signed_in("admin"), **headers})
    response: Any = await worker.fetch(asked)
    assert woken == []
    return response.status, json.loads(response.body), registry


@pytest.mark.parametrize("foreign", FOREIGN, ids=lambda headers: " ".join(headers.values()))
@pytest.mark.parametrize(("method", "path"), CHANGES)
async def test_another_site_changes_nothing(method: str, path: str, foreign: dict[str, str]) -> None:
    status, body, registry = await _ask(method, path, foreign)
    assert (status, body) == (403, {"error": "cross_site_blocked"})
    assert list(registry.data) == ["session:s1"]


@pytest.mark.parametrize("own", [{}, {"Sec-Fetch-Site": "same-origin"}, {"Origin": ORIGIN}])
async def test_the_site_itself_and_a_program_do(own: dict[str, str]) -> None:
    status, body, registry = await _ask("POST", "/api/connect", own)
    assert status == 200
    assert registry.entry(body["session_id"]) is not None


async def test_another_site_may_ask_what_it_cannot_read() -> None:
    assert (await _ask("GET", "/api/sessions", FOREIGN[0]))[0] == 200
