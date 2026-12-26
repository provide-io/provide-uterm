#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Unit tests for entry.py — Default.fetch() dispatch logic."""

from __future__ import annotations

from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default

from provide.uterm.tunnel.token_hash import hash_token

# ---------------------------------------------------------------------------
# _extract_worker_id
# ---------------------------------------------------------------------------


def test_read_header_skips_individually_raising_names() -> None:
    """_read_header continues past names whose .get() itself raises.

    Pathological JS-bridged headers proxies can raise on specific keys
    depending on character encoding; the defensive try/continue guards
    that.  Without this test the ``except Exception: continue`` branch
    is uncovered.
    """
    from provide.uterm.cloudflare.entry.auth import _read_header

    class _FlakyHeaders:
        def get(self, k: str, default: object = None) -> object:
            if k == "cf-access-client-id":
                raise RuntimeError("boom")
            return "svc.access" if k == "CF-Access-Client-Id" else default

    req = SimpleNamespace(headers=_FlakyHeaders())
    # First name raises → continue; second name returns a value.
    assert _read_header(req, "cf-access-client-id", "CF-Access-Client-Id") == "svc.access"


def test_read_header_returns_empty_when_headers_access_raises() -> None:
    """_read_header returns '' when reading ``request.headers`` itself raises (81-82)."""
    from provide.uterm.cloudflare.entry.auth import _read_header

    class _Req:
        @property
        def headers(self) -> object:
            raise RuntimeError("no headers bridge")

    assert _read_header(_Req(), "X-Any") == ""


def test_read_header_skips_empty_value_and_returns_next() -> None:
    """An empty header value is skipped (88->83 continue) in favour of a later name."""
    from provide.uterm.cloudflare.entry.auth import _read_header

    headers = {"X-First": "", "X-Second": "value"}
    req = SimpleNamespace(headers=headers)
    assert _read_header(req, "X-First", "X-Second") == "value"


def test_read_header_returns_empty_when_no_name_matches() -> None:
    """When no requested name has a value the loop falls through to '' (90)."""
    from provide.uterm.cloudflare.entry.auth import _read_header

    req = SimpleNamespace(headers={"X-First": ""})
    assert _read_header(req, "X-First", "X-Missing") == ""


async def test_resolve_principal_id_cf_access_service_token_header_is_not_trusted() -> None:
    """Raw CF Access service-token header does not establish principal identity."""
    from provide.uterm.cloudflare.config import CloudflareConfig
    from provide.uterm.cloudflare.entry.auth import _resolve_principal_id

    config = CloudflareConfig.from_env(
        SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN="test-worker-token-padded-to-32xyz",
        )
    )
    client_id = "abc123.access"
    req = SimpleNamespace(
        headers=SimpleNamespace(get=lambda k, d=None: client_id if k.lower() == "cf-access-client-id" else d)
    )
    result = await _resolve_principal_id(req, config)
    assert result == "anonymous"


def _make_default(env_attrs: dict | None = None) -> Default:
    # from_env only accepts jwt mode now; build a valid jwt config and override the
    # in-memory mode to ``dev`` unless the caller explicitly requested jwt enforcement.
    attrs: dict = {
        "AUTH_MODE": "jwt",
        "JWT_JWKS_URL": JWKS_URL,
        "WORKER_BEARER_TOKEN": "test-worker-token-padded-to-32xyz",
    }
    force_dev = not (env_attrs and env_attrs.get("AUTH_MODE") == "jwt")
    if env_attrs:
        attrs.update(env_attrs)
    from provide.uterm.cloudflare.config import CloudflareConfig

    env = SimpleNamespace(**attrs)
    d = Default(env)
    d._config = CloudflareConfig.from_env(env)
    if force_dev:
        d._config.jwt.mode = "dev"
    return d


# ---------------------------------------------------------------------------
# F3: SPA page_kind honors the URL path kind (inspect / replay)
# ---------------------------------------------------------------------------


@pytest.mark.usefixtures("frontend_is_built")
async def test_inspect_page_with_valid_share_cookie_gets_inspect_kind() -> None:
    """F3: /app/inspect/{id} with a share cookie renders page_kind='inspect'."""
    import json as _json

    session = {
        "share_token_hash": hash_token("shared-tok"),
        "control_token_hash": hash_token("ctrl-tok"),
        "expires_at": __import__("time").time() + 3600,
    }
    kv = SimpleNamespace(get=AsyncMock(return_value=_json.dumps(session)))
    d = _make_default({"SESSION_REGISTRY": kv})
    req = SimpleNamespace(
        url="https://x/app/inspect/tun-abc",
        headers=SimpleNamespace(get=lambda k, d=None: "uterm_tunnel_tun-abc=shared-tok" if k == "cookie" else d),
    )
    resp = await d.fetch(req)
    assert resp.status == 200
    bootstrap = _json.loads(resp.body.split("id='app-bootstrap'>")[1].split("</script>")[0])  # type: ignore[union-attr]
    assert bootstrap["page_kind"] == "inspect"


@pytest.mark.usefixtures("frontend_is_built")
async def test_replay_page_with_valid_share_cookie_gets_replay_kind() -> None:
    """F3: /app/replay/{id} with a share cookie renders page_kind='replay'."""
    import json as _json

    session = {
        "share_token_hash": hash_token("replay-tok"),
        "control_token_hash": hash_token("ctrl-tok"),
        "expires_at": __import__("time").time() + 3600,
    }
    kv = SimpleNamespace(get=AsyncMock(return_value=_json.dumps(session)))
    d = _make_default({"SESSION_REGISTRY": kv})
    req = SimpleNamespace(
        url="https://x/app/replay/tun-abc",
        headers=SimpleNamespace(get=lambda k, d=None: "uterm_tunnel_tun-abc=replay-tok" if k == "cookie" else d),
    )
    resp = await d.fetch(req)
    assert resp.status == 200
    bootstrap = _json.loads(resp.body.split("id='app-bootstrap'>")[1].split("</script>")[0])  # type: ignore[union-attr]
    assert bootstrap["page_kind"] == "replay"
