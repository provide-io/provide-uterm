#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Coverage tests for entry.py and state/registry.py."""

from __future__ import annotations

import json
from types import SimpleNamespace
from unittest.mock import AsyncMock

# Ensure cf_types fallback classes (Response, WorkerEntrypoint, DurableObject) are
# loaded before entry.py is imported — entry.py's module-level class definition
# ``class Default(WorkerEntrypoint)`` needs WorkerEntrypoint to be non-None.
import provide.uterm.cloudflare.cf_types  # noqa: F401

# ---------------------------------------------------------------------------
# Shared helpers
# ---------------------------------------------------------------------------


def _make_default(env_attrs: dict | None = None):
    from provide.uterm.cloudflare.entry import Default

    attrs: dict = {"AUTH_MODE": "dev"}
    if env_attrs:
        attrs.update(env_attrs)
    return Default(SimpleNamespace(**attrs))


def _req(path: str, method: str = "GET", headers: dict | None = None) -> SimpleNamespace:
    hdr = headers or {}

    def _get(k, default=None):
        return hdr.get(k, default)

    return SimpleNamespace(url=f"https://x{path}", method=method, headers=SimpleNamespace(get=_get))


# ---------------------------------------------------------------------------
# _resolve_spa_route (lines 129-141)
# ---------------------------------------------------------------------------


def test_has_cf_service_token_exception_handling() -> None:
    from provide.uterm.cloudflare.entry.auth import _has_cf_service_token

    class _Bad:
        @property
        def headers(self):
            raise RuntimeError("boom")

    assert _has_cf_service_token(_Bad()) is False


# ---------------------------------------------------------------------------
# _handle_connect (lines 245-281)
# ---------------------------------------------------------------------------


async def test_handle_connect_post_creates_session() -> None:
    from provide.uterm.cloudflare.config import CloudflareConfig, JwtConfig
    from provide.uterm.cloudflare.entry.handlers import _handle_connect

    async def _text() -> str:
        return json.dumps({"connector_type": "telnet", "display_name": "My Session", "input_mode": "open"})

    req = SimpleNamespace(method="POST", text=_text)
    kv = AsyncMock()
    env = SimpleNamespace(SESSION_REGISTRY=kv)
    resp = await _handle_connect(req, env, CloudflareConfig(jwt=JwtConfig(mode="dev")))
    assert resp.status == 200
    data = json.loads(resp.body)
    assert data["connector_type"] == "telnet"
    assert data["display_name"] == "My Session"
    assert data["input_mode"] == "open"
    assert data["url"].startswith("/app/session/connect-")
    kv.put.assert_awaited_once()


async def test_handle_connect_non_post_returns_405() -> None:
    from provide.uterm.cloudflare.config import CloudflareConfig
    from provide.uterm.cloudflare.entry.handlers import _handle_connect

    resp = await _handle_connect(SimpleNamespace(method="GET"), SimpleNamespace(), CloudflareConfig())
    assert resp.status == 405


async def test_handle_connect_no_kv_returns_500() -> None:
    from provide.uterm.cloudflare.config import CloudflareConfig, JwtConfig
    from provide.uterm.cloudflare.entry.handlers import _handle_connect

    async def _text() -> str:
        return json.dumps({})

    resp = await _handle_connect(
        SimpleNamespace(method="POST", text=_text),
        SimpleNamespace(SESSION_REGISTRY=None),
        CloudflareConfig(jwt=JwtConfig(mode="dev")),
    )
    assert resp.status == 500


async def test_handle_connect_refuses_bad_json() -> None:
    from provide.uterm.cloudflare.config import CloudflareConfig, JwtConfig
    from provide.uterm.cloudflare.entry.handlers import _handle_connect

    async def _text() -> str:
        return '{"connector_type": '

    kv = AsyncMock()
    resp = await _handle_connect(
        SimpleNamespace(method="POST", text=_text),
        SimpleNamespace(SESSION_REGISTRY=kv),
        CloudflareConfig(jwt=JwtConfig(mode="dev")),
    )
    assert (resp.status, json.loads(resp.body)) == (422, {"error": "request body must be a JSON object"})
    kv.put.assert_not_awaited()


async def test_handle_connect_dev_mode_sets_public_no_owner() -> None:
    """In dev/none mode, quick-connect sessions must be public with no owner."""
    from provide.uterm.cloudflare.config import CloudflareConfig, JwtConfig
    from provide.uterm.cloudflare.entry.handlers import _handle_connect

    async def _text() -> str:
        return json.dumps({})

    kv = AsyncMock()
    cfg = CloudflareConfig(jwt=JwtConfig(mode="dev"))
    resp = await _handle_connect(
        SimpleNamespace(method="POST", text=_text, headers=SimpleNamespace(get=lambda k, d=None: None)),
        SimpleNamespace(SESSION_REGISTRY=kv),
        cfg,
    )
    data = json.loads(resp.body)
    assert data["owner"] is None
    assert data["visibility"] == "public"
