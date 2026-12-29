#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The session tools against the server's own routes, nothing in between mocked.

A mock answers in whatever shape the test gives it. These hold the tools to
the shape and the limits the server really has.
"""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock

import pytest
from fastapi import FastAPI
from httpx2 import ASGITransport
from mcp.server.mcpserver import MCPServer
from mcp.types import CallToolResult
from provide.uterm.server.app import create_server_app
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.config import config_from_mapping

from provide.uterm.ai.server import create_mcp_app

_SCREEN = "\x1b[31mone\x1b[0m\ntwo\nthree"
_SESSION = {"session_id": "s1", "display_name": "Test", "connector_type": "shell", "auto_start": False}


@pytest.fixture
def app() -> FastAPI:
    config = {
        "server": {"host": "127.0.0.1", "port": 0},
        "auth": {
            "mode": "header",
            "header_mode_acknowledged": True,
            "worker_bearer_token": "test-bearer-token-32-chars-long-x",
        },
        "sessions": [_SESSION],
    }
    return create_server_app(config_from_mapping(config))


@pytest.fixture
def mcp(app: FastAPI) -> MCPServer:
    return create_mcp_app(
        "http://test",
        transport=ASGITransport(app=app),
        headers={"X-Uterm-Principal": "tester", "X-Uterm-Role": "admin"},
    )


async def _call(mcp: MCPServer, tool: str, **args: Any) -> dict[str, Any]:
    result = await mcp.call_tool(tool, {"session_id": "s1", **args})
    assert isinstance(result, CallToolResult)
    return result.structured_content  # type: ignore[no-any-return]


async def _show(app: FastAPI) -> None:
    hub: TermHub = app.state.uterm_hub
    await hub.register_worker("s1", AsyncMock())
    await hub.update_last_snapshot(
        "s1", {"type": "snapshot", "screen": _SCREEN, "cursor": {"x": 1, "y": 2}, "cols": 80, "rows": 24, "ts": 1.0}
    )


async def test_text_is_the_default_and_is_only_the_screen(app: FastAPI, mcp: MCPServer) -> None:
    await _show(app)
    assert await _call(mcp, "session_read") == {"success": True, "screen": "one\ntwo\nthree"}


async def test_tail_lines_trims_what_the_server_sent(app: FastAPI, mcp: MCPServer) -> None:
    await _show(app)
    assert await _call(mcp, "session_read", tail_lines=2) == {"success": True, "screen": "two\nthree"}


async def test_rendered_adds_the_layout(app: FastAPI, mcp: MCPServer) -> None:
    await _show(app)
    assert await _call(mcp, "session_read", output="rendered") == {
        "success": True,
        "screen": "one\ntwo\nthree",
        "cursor": {"x": 1, "y": 2},
        "cols": 80,
        "rows": 24,
    }


async def test_raw_is_everything_the_server_sent(app: FastAPI, mcp: MCPServer) -> None:
    await _show(app)
    result = await _call(mcp, "session_read", output="raw", tail_lines=1)
    assert (result["screen"], result["type"], result["ts"]) == ("three", "snapshot", 1.0)


async def test_a_session_with_nothing_to_show_answers_null(mcp: MCPServer) -> None:
    assert await _call(mcp, "session_read", tail_lines=1) == {"success": True, "data": None}


@pytest.mark.parametrize("tool", ["session_watch", "session_subscribe"])
async def test_the_most_a_tool_lets_through_is_accepted_by_the_route(app: FastAPI, mcp: MCPServer, tool: str) -> None:
    watch = AsyncMock(return_value={"events": []})
    app.state.uterm_registry.watch_session_events = watch
    limit = {"session_watch": "timeout_s", "session_subscribe": "duration_s"}[tool]
    result = await _call(mcp, tool, pattern="a" * 200, max_events=10**6, **{limit: 10**6})
    assert result["success"] is True, result
    assert watch.await_args is not None
    assert watch.await_args.kwargs["timeout_ms"] == 30_000


@pytest.mark.parametrize("tool", ["session_watch", "session_subscribe"])
async def test_a_pattern_the_route_refuses_is_refused_by_the_tool(mcp: MCPServer, tool: str) -> None:
    result = await _call(mcp, tool, pattern="a" * 201)
    assert result == {"success": False, "error": "invalid_pattern", "detail": "pattern too long (max 200 chars)"}
