#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A key that the registry does not have, which the edge answers with ``null``."""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import JsNull, Registry, request, signed_in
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
