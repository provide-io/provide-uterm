#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A key that the registry does not have, which the edge answers with ``null``."""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any

import pytest
from cf_js_values import JsNull
from cf_session_doubles import Edge, Registry, request, signed_in
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default
from provide.uterm.cloudflare.state.registry import get_kv_session, kv_text


async def test_null_is_nothing() -> None:
    registry = Registry({"s1": {"visibility": "public"}})
    assert isinstance(await registry.get("session:s2"), JsNull)
    assert await kv_text(registry, "session:s2") is None
    assert await get_kv_session(SimpleNamespace(SESSION_REGISTRY=registry), "s2") is None
    assert await get_kv_session(SimpleNamespace(SESSION_REGISTRY=registry), "s1") == {"visibility": "public"}


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("POST", "/api/tunnels/none/tokens/rotate"),
        ("DELETE", "/api/tunnels/none/tokens"),
        ("GET", "/api/profiles/none"),
        ("PUT", "/api/profiles/none"),
        ("DELETE", "/api/profiles/none"),
        ("POST", "/api/profiles/none/connect"),
        ("GET", "/s/none"),
    ],
)
async def test_what_is_not_there_is_not_found(method: str, path: str) -> None:
    worker: Any = Default(
        None,
        SimpleNamespace(
            AUTH_MODE="jwt", JWT_JWKS_URL=JWKS_URL, WORKER_BEARER_TOKEN="w" * 40, SESSION_REGISTRY=Registry()
        ),
    )
    response = await worker.fetch(request(path, method=method, body={}, headers=signed_in("admin")))
    assert response.status == 404


async def test_a_column_that_is_null_is_nothing() -> None:
    """After a wake the owner nobody is came as ``null``, which no JSON can hold."""
    edge = Edge("s1", Registry({"s1": {"visibility": "public", "owner": None}}))
    assert (await edge.ask("/api/sessions/s1", headers=signed_in("admin")))[0] == 200
    edge.wake()
    assert edge.runtime.meta["owner"] is None
    status, session = await edge.ask("/api/sessions/s1", headers=signed_in("admin"))
    assert (status, session["owner"]) == (200, None)


async def test_a_webhook_without_a_pattern_is_listed() -> None:
    edge = Edge("s1", Registry({"s1": {"visibility": "public", "owner": None}}))
    made, _ = await edge.ask(
        "/api/sessions/s1/webhooks", method="POST", body={"url": "https://93.184.216.34/hook"}, headers=signed_in()
    )
    assert made in {200, 201}
    status, listed = await edge.ask("/api/sessions/s1/webhooks", headers=signed_in())
    assert (status, len(listed["webhooks"] if isinstance(listed, dict) else listed)) == (200, 1)
