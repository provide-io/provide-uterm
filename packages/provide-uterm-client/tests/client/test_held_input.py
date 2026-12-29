#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Keys the server took but did not type are not reported as sent."""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock

import pytest
from fastapi import FastAPI
from httpx2 import ASGITransport
from provide.uterm.server.bridge.hub import PolicyDecision, TermHub
from provide.uterm.server.bridge.models import WorkerTermState

from provide.uterm.ai.server import create_mcp_app
from provide.uterm.client.hijack import HijackClient
from provide.uterm.client.mcp_tools import hijack_tools

WID = "w1"


class _Policy:
    async def intercept_input(self, data: str, _context: Any) -> PolicyDecision:
        action: Any = "deny" if "rm" in data else "hold" if "sudo" in data else "allow"
        return PolicyDecision(action=action)


@pytest.fixture
def transport() -> ASGITransport:
    hub = TermHub(resolve_browser_role=lambda _ws, _wid: "admin", policy_gate=_Policy())
    hub.registry._workers[WID] = WorkerTermState(worker_ws=AsyncMock())
    app = FastAPI()
    app.include_router(hub.create_router())
    return ASGITransport(app=app)


async def _sends(transport: ASGITransport, send: Any) -> list[Any]:
    async with HijackClient("http://test", transport=transport) as client:
        ok, lease = await client.acquire(WID)
        assert ok
    return [await send(lease["hijack_id"], keys) for keys in ("l", "s\r", "rm x\r", "sudo id\r", "ls\r")]


async def test_the_client_tells_typed_from_held(transport: ASGITransport) -> None:
    client = HijackClient("http://test", transport=transport)

    async def send(hijack_id: str, keys: str) -> Any:
        return await client.send(WID, hijack_id, keys=keys)

    kept, typed, refused, held, waiting = await _sends(transport, send)
    assert kept == (False, {"ok": False, "status": "buffered"})
    assert typed[0] is True
    assert typed[1]["sent"] == "ls\r"
    assert refused == (False, {"error": "Command part blocked by policy: rm x\r"})
    assert held[0] is False
    assert held[1]["status"] == "approval_required"
    assert set(held[1]) == {"ok", "status", "request_id", "expires_at"}
    assert waiting == (False, {"error": "Earlier input is waiting for approval."})


@pytest.mark.parametrize("registered", [False, True], ids=["the plain tools", "the MCP server's tools"])
async def test_the_tool_says_what_became_of_the_keys(transport: ASGITransport, registered: bool) -> None:
    app = create_mcp_app("http://test", transport=transport, default_role="admin")
    tool = hijack_tools("http://test", transport=transport)[3]

    async def send(hijack_id: str, keys: str) -> Any:
        if not registered:
            return await tool(WID, hijack_id, keys)
        result: Any = await app.call_tool("hijack_send", {"worker_id": WID, "hijack_id": hijack_id, "keys": keys})
        return result.structured_content

    kept, typed, refused, held, waiting = await _sends(transport, send)
    assert (typed["success"], "message" in typed) == (True, False)
    assert (kept["success"], kept["status"]) == (False, "buffered")
    assert kept["message"].startswith("Not typed yet: the server keeps the keys until the line is complete.")
    assert (held["success"], held["status"]) == (False, "approval_required")
    assert held["message"].startswith("Not typed: the command waits for approval. Do not send it again;")
    assert held["request_id"]
    for answer in (refused, waiting):
        assert answer["success"] is False
        assert "message" not in answer
