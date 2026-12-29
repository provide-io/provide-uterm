#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""HTTP-mode and _http_request tests for register_manager_tools."""

from __future__ import annotations

import asyncio
import json
from unittest.mock import AsyncMock, patch

import pytest
from mcp.server.mcpserver import MCPServer
from provide.uterm.server import _http

from provide.uterm.manager.mcp_tools import register_manager_tools


async def _call(mcp_app, tool_name: str, args: dict | None = None) -> dict:
    """Call a tool on the MCP app and return structured_content."""
    result = await mcp_app.call_tool(tool_name, args or {})
    return result.structured_content


# ---------------------------------------------------------------------------
# _http_request helper
# ---------------------------------------------------------------------------


class TestHttpRequest:
    """Cover the _http_request helper function (lines 35-45)."""

    @pytest.mark.asyncio
    async def test_success_dict_response(self) -> None:
        from provide.uterm.manager.mcp_tools import _http_request

        answer = _http.Answer(200, json.dumps({"ok": True}).encode())
        with patch.object(_http, "send_checked", AsyncMock(return_value=answer)):
            ok, data = await _http_request("http://x", "GET", "/path")
        assert ok is True
        assert data == {"ok": True}

    @pytest.mark.asyncio
    async def test_success_non_dict_response(self) -> None:
        from provide.uterm.manager.mcp_tools import _http_request

        answer = _http.Answer(200, json.dumps(["a", "b"]).encode())
        with patch.object(_http, "send_checked", AsyncMock(return_value=answer)):
            ok, data = await _http_request("http://x", "GET", "/path")
        assert ok is True
        assert data == {"value": ["a", "b"]}

    @pytest.mark.asyncio
    async def test_error_status_dict(self) -> None:
        from provide.uterm.manager.mcp_tools import _http_request

        answer = _http.Answer(404, json.dumps({"error": "not found"}).encode())
        with patch.object(_http, "send_checked", AsyncMock(return_value=answer)):
            ok, data = await _http_request("http://x", "GET", "/path")
        assert ok is False
        assert data == {"error": "not found"}

    @pytest.mark.asyncio
    async def test_error_status_non_dict(self) -> None:
        from provide.uterm.manager.mcp_tools import _http_request

        answer = _http.Answer(500, json.dumps("internal error").encode())
        with patch.object(_http, "send_checked", AsyncMock(return_value=answer)):
            ok, data = await _http_request("http://x", "GET", "/path")
        assert ok is False
        assert "error" in data

    @pytest.mark.asyncio
    async def test_network_exception(self) -> None:
        from provide.uterm.manager.mcp_tools import _http_request

        with patch.object(_http, "send_checked", AsyncMock(side_effect=ConnectionError("refused"))):
            ok, data = await _http_request("http://x", "GET", "/path")
        assert ok is False
        assert "refused" in data["error"]

    @pytest.mark.parametrize(
        ("status", "body", "error"),
        [
            ("200 OK", b"{}".ljust(_http.MAX_ANSWER_BYTES + 1), "the answer is longer than 1048576 bytes"),
            # Not followed: what it would ask is not the manager's to choose.
            (
                "307 Temporary Redirect\r\nLocation: /elsewhere",
                b'{"moved": "/elsewhere"}',
                "redirect refused: HTTP 307",
            ),
        ],
    )
    async def test_the_manager_is_asked_once_and_its_answer_is_bounded(self, monkeypatch, status, body, error) -> None:
        from provide.uterm.manager.mcp_tools import _http_request

        asked: list[bytes] = []

        async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            asked.append((await reader.readuntil(b"\r\n\r\n")).split(b"\r\n")[0])
            writer.write(f"HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body)
            await writer.drain()
            writer.close()

        # The manager is on this host or beside it: no proxy knows the way.
        monkeypatch.setenv("http_proxy", "http://127.0.0.1:1")
        monkeypatch.setenv("no_proxy", "")
        server = await asyncio.start_server(serve, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        answer = await _http_request(f"http://127.0.0.1:{port}", "POST", "/swarm/kill-all")
        server.close()

        assert asked == [b"POST /swarm/kill-all HTTP/1.1"]
        assert answer == (False, {"error": error})


# ---------------------------------------------------------------------------
# HTTP mode (base_url) tools
# ---------------------------------------------------------------------------


@pytest.fixture
def http_app():
    app = MCPServer("test-manager-tools")
    register_manager_tools(app, base_url="http://manager:2272")
    return app


def _mock_http(ok: bool, data: dict) -> AsyncMock:
    """Patch _http_request to return a fixed (ok, data) tuple."""
    return patch(
        "provide.uterm.manager.mcp_tools._http_request",
        new=AsyncMock(return_value=(ok, data)),
    )


class TestHttpModeSwarm:
    @pytest.mark.asyncio
    async def test_swarm_status_ok(self, http_app) -> None:
        with _mock_http(True, {"total_agents": 3}):
            result = await _call(http_app, "swarm_status")
        assert result["total_agents"] == 3

    @pytest.mark.asyncio
    async def test_swarm_status_error(self, http_app) -> None:
        with _mock_http(False, {"error": "conn refused"}):
            result = await _call(http_app, "swarm_status")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_spawn_batch_ok(self, http_app) -> None:
        with _mock_http(True, {"status": "spawning"}):
            result = await _call(http_app, "swarm_spawn_batch", {"config_paths": ["/a.yaml"]})
        assert result["status"] == "spawning"

    @pytest.mark.asyncio
    async def test_swarm_spawn_batch_error(self, http_app) -> None:
        with _mock_http(False, {"error": "fail"}):
            result = await _call(http_app, "swarm_spawn_batch", {"config_paths": ["/a.yaml"]})
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_pause_ok(self, http_app) -> None:
        with _mock_http(True, {"paused": True}):
            result = await _call(http_app, "swarm_pause")
        assert result["paused"] is True

    @pytest.mark.asyncio
    async def test_swarm_pause_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "swarm_pause")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_resume_ok(self, http_app) -> None:
        with _mock_http(True, {"paused": False}):
            result = await _call(http_app, "swarm_resume")
        assert result["paused"] is False

    @pytest.mark.asyncio
    async def test_swarm_resume_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "swarm_resume")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_kill_all_ok(self, http_app) -> None:
        with _mock_http(True, {"count": 2}):
            result = await _call(http_app, "swarm_kill_all")
        assert result["count"] == 2

    @pytest.mark.asyncio
    async def test_swarm_kill_all_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "swarm_kill_all")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_clear_ok(self, http_app) -> None:
        with _mock_http(True, {"cleared": 1}):
            result = await _call(http_app, "swarm_clear")
        assert result["cleared"] == 1

    @pytest.mark.asyncio
    async def test_swarm_clear_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "swarm_clear")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_prune_ok(self, http_app) -> None:
        with _mock_http(True, {"pruned": 1}):
            result = await _call(http_app, "swarm_prune")
        assert result["pruned"] == 1

    @pytest.mark.asyncio
    async def test_swarm_prune_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "swarm_prune")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_swarm_set_desired_ok(self, http_app) -> None:
        with _mock_http(True, {"desired_agents": 5}):
            result = await _call(http_app, "swarm_set_desired", {"count": 5})
        assert result["desired_agents"] == 5

    @pytest.mark.asyncio
    async def test_swarm_set_desired_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "swarm_set_desired", {"count": 5})
        assert "error" in result


class TestHttpModeAgents:
    @pytest.mark.asyncio
    async def test_agent_list_ok(self, http_app) -> None:
        with _mock_http(True, {"total": 1, "agents": []}):
            result = await _call(http_app, "agent_list")
        assert result["total"] == 1

    @pytest.mark.asyncio
    async def test_agent_list_with_state_ok(self, http_app) -> None:
        with _mock_http(True, {"total": 0, "agents": []}):
            result = await _call(http_app, "agent_list", {"state": "running"})
        assert result["total"] == 0

    @pytest.mark.asyncio
    async def test_agent_list_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "agent_list")
        assert "error" in result

    @pytest.mark.asyncio
    async def test_agent_status_ok(self, http_app) -> None:
        with _mock_http(True, {"agent_id": "agent_000", "state": "running"}):
            result = await _call(http_app, "agent_status", {"agent_id": "agent_000"})
        assert result["agent_id"] == "agent_000"

    @pytest.mark.asyncio
    async def test_agent_status_error(self, http_app) -> None:
        with _mock_http(False, {"error": "not found"}):
            result = await _call(http_app, "agent_status", {"agent_id": "nope"})
        assert "error" in result

    @pytest.mark.asyncio
    async def test_agent_kill_ok(self, http_app) -> None:
        with _mock_http(True, {"agent_id": "agent_000", "action": "kill"}):
            result = await _call(http_app, "agent_kill", {"agent_id": "agent_000"})
        assert result["action"] == "kill"

    @pytest.mark.asyncio
    async def test_agent_kill_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "agent_kill", {"agent_id": "nope"})
        assert "error" in result

    @pytest.mark.asyncio
    async def test_agent_pause_ok(self, http_app) -> None:
        with _mock_http(True, {"paused": True}):
            result = await _call(http_app, "agent_pause", {"agent_id": "agent_000"})
        assert result["paused"] is True

    @pytest.mark.asyncio
    async def test_agent_pause_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "agent_pause", {"agent_id": "nope"})
        assert "error" in result

    @pytest.mark.asyncio
    async def test_agent_resume_ok(self, http_app) -> None:
        with _mock_http(True, {"paused": False}):
            result = await _call(http_app, "agent_resume", {"agent_id": "agent_000"})
        assert result["paused"] is False

    @pytest.mark.asyncio
    async def test_agent_resume_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "agent_resume", {"agent_id": "nope"})
        assert "error" in result

    @pytest.mark.asyncio
    async def test_agent_restart_ok(self, http_app) -> None:
        with _mock_http(True, {"queued": True}):
            result = await _call(http_app, "agent_restart", {"agent_id": "agent_000"})
        assert result["queued"] is True

    @pytest.mark.asyncio
    async def test_agent_restart_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "agent_restart", {"agent_id": "nope"})
        assert "error" in result

    @pytest.mark.asyncio
    async def test_agent_events_ok(self, http_app) -> None:
        with _mock_http(True, {"agent_id": "agent_000", "events": []}):
            result = await _call(http_app, "agent_events", {"agent_id": "agent_000"})
        assert result["agent_id"] == "agent_000"

    @pytest.mark.asyncio
    async def test_agent_events_error(self, http_app) -> None:
        with _mock_http(False, {"error": "x"}):
            result = await _call(http_app, "agent_events", {"agent_id": "nope"})
        assert "error" in result
