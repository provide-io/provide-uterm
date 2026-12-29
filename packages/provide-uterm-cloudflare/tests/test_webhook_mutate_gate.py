#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""H4: webhook install requires mutate capability, not mere public-session read."""

from __future__ import annotations

import sqlite3
from types import SimpleNamespace

import pytest
from provide.uterm.cloudflare.do._webhooks import route_webhooks
from provide.uterm.cloudflare.state.store import SqliteStateStore


class _Resp:
    def __init__(self, status: int, body: bytes = b"{}") -> None:
        self.status = status
        self.body = body


@pytest.mark.asyncio
async def test_route_webhooks_register_rejects_http_and_metadata() -> None:
    """URL filter rejects http/metadata/loopback at registration."""
    conn = sqlite3.connect(":memory:")
    store = SqliteStateStore(conn.execute)
    store.migrate()

    class _Runtime:
        def __init__(self) -> None:
            self.store = store
            self.worker_id = "w1"
            self.env = None

        async def request_json(self, _req: object) -> dict:
            return self._body  # type: ignore[attr-defined]

    runtime = _Runtime()
    for bad in ("http://example.com/hook", "https://169.254.169.254/hook", "https://127.0.0.1/hook"):
        runtime._body = {"url": bad}
        req = SimpleNamespace(method="POST", url="https://x/api/sessions/w1/webhooks")
        resp = await route_webhooks(runtime, req, "/api/sessions/w1/webhooks", str(req.url), "POST", "w1")
        assert getattr(resp, "status", None) == 422, bad
