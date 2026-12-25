#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import asyncio
import contextlib
import hashlib
import hmac
import json
import time
from unittest.mock import AsyncMock, MagicMock, patch

import pytest
from provide.uterm.server.webhook_signing import build_webhook_signature

from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig
from provide.uterm.manager.core import AgentManager
from provide.uterm.manager.ext import EVENT_AGENT_KILLED, EVENT_AGENT_SPAWNED, WebhookAgentSpawnPolicyGate
from provide.uterm.manager.process import AgentProcessManager


@pytest.fixture
def manager():
    config = ManagerConfig()
    mgr = AgentManager(config)
    pm = AgentProcessManager(mgr)
    mgr.agent_process_manager = pm
    return mgr


@pytest.mark.asyncio
async def test_spawn_policy_gate_allow(manager):
    """If policy gate allows, spawn proceeds."""
    pm = manager.agent_process_manager
    gate = AsyncMock()
    gate.intercept_spawn.return_value = True
    pm.set_policy_gate(gate)

    # Mock loading and process spawning
    with (
        patch.object(pm, "_load_worker_type", return_value=("shell", {})),
        patch.object(pm, "_get_registry_entry") as mock_reg,
        patch.object(pm, "_spawn_process", return_value=MagicMock(pid=1234)),
        patch("pathlib.Path.exists", return_value=True),
    ):
        mock_reg.return_value.worker_module = "fake_worker"

        agent_id = await pm.spawn_agent("fake_config.yaml", "agent_001")

        assert agent_id == "agent_001"
        gate.intercept_spawn.assert_awaited_once()


@pytest.mark.asyncio
async def test_spawn_policy_gate_reject(manager):
    """If policy gate rejects, spawn raises RuntimeError."""
    pm = manager.agent_process_manager
    gate = AsyncMock()
    gate.intercept_spawn.return_value = False
    pm.set_policy_gate(gate)

    with (
        patch.object(pm, "_load_worker_type", return_value=("shell", {})),
        patch("pathlib.Path.exists", return_value=True),
    ):
        with pytest.raises(RuntimeError, match="Spawn rejected by policy"):
            await pm.spawn_agent("fake_config.yaml", "agent_001")

        gate.intercept_spawn.assert_awaited_once()


@pytest.mark.asyncio
async def test_lifecycle_telemetry(manager):
    """Standardized DAS events are emitted on spawn and kill."""
    pm = manager.agent_process_manager

    # spawn_agent now logs via process_impl_spawn.logger (it was extracted there),
    # while kill_agent still logs via process_impl.logger. Patch BOTH module loggers
    # with the same mock so both spawn + kill events land on it.
    mock_logger = MagicMock()
    with (
        patch("provide.uterm.manager.process_impl.logger", mock_logger),
        patch("provide.uterm.manager.process_impl_spawn.logger", mock_logger),
        patch.object(pm, "_load_worker_type", return_value=("shell", {})),
        patch.object(pm, "_get_registry_entry") as mock_reg,
        patch.object(pm, "_spawn_process", return_value=MagicMock(pid=1234)),
        patch.object(pm, "_stop_process_tree"),
        patch("pathlib.Path.exists", return_value=True),
    ):
        mock_reg.return_value.worker_module = "fake_worker"

        # Spawn
        await pm.spawn_agent("fake_config.yaml", "agent_001")
        mock_logger.info.assert_any_call(EVENT_AGENT_SPAWNED, agent_id="agent_001", pid=1234, worker_type="shell")

        # Kill
        await pm.kill_agent("agent_001")
        mock_logger.info.assert_any_call(EVENT_AGENT_KILLED, agent_id="agent_001")


def test_create_manager_app_installs_webhook_policy_gate(tmp_path):
    config = ManagerConfig(
        state_file=str(tmp_path / "state.json"),
        timeseries_dir=str(tmp_path / "metrics"),
        log_dir=str(tmp_path / "logs"),
        spawn_policy_webhook_url="https://policy.example/spawn",
        spawn_policy_webhook_secret="secret",
        spawn_policy_webhook_timeout_s=1.25,
        egress_proxy_url="http://proxy.example:3128",
    )

    _app, mgr = create_manager_app(config)

    gate = mgr.agent_process_manager._policy_gate
    assert isinstance(gate, WebhookAgentSpawnPolicyGate)
    assert gate.url == "https://policy.example/spawn"
    assert gate.secret == "secret"
    assert gate.timeout == 1.25
    assert gate._egress_proxy_url == "http://proxy.example:3128"


class _Engine:
    """A policy engine on a loopback port, known by the name ``policy.example``."""

    def __init__(self) -> None:
        self.url = ""
        self.requests: list[tuple[str, dict[str, str], bytes]] = []
        self.status = "200 OK"
        self.headers = ""
        self.body = b'{"allow": true}'
        # What it signs its answers with, over the body or over other bytes.
        self.secret = ""
        self.signs: bytes | None = None

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        line, *fields = (await reader.readuntil(b"\r\n\r\n")).decode().strip().split("\r\n")
        headers = {name.lower(): value for name, _, value in (field.partition(": ") for field in fields)}
        self.requests.append((line, headers, await reader.readexactly(int(headers["content-length"]))))
        length = f"Content-Length: {len(self.body)}\r\nConnection: close\r\n"
        signature = ""
        if self.secret:
            now = str(time.time())
            digest = build_webhook_signature(self.secret, self.body if self.signs is None else self.signs, now)
            signature = f"X-Uterm-Timestamp: {now}\r\nX-Uterm-Signature: {digest}\r\n"
        writer.write(f"HTTP/1.1 {self.status}\r\n{self.headers}{signature}{length}\r\n".encode() + self.body)
        with contextlib.suppress(ConnectionError):
            await writer.drain()
        writer.close()


@pytest.fixture
async def engine(monkeypatch):
    # The guard is told the address; the name itself leads nowhere, and neither
    # does the proxy of the environment.
    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    for name in ("http_proxy", "https_proxy", "all_proxy"):
        monkeypatch.setenv(name, "http://127.0.0.1:1")
    monkeypatch.setenv("no_proxy", "")
    engine = _Engine()
    server = await asyncio.start_server(engine.serve, "127.0.0.1", 0)
    engine.url = f"http://policy.example:{server.sockets[0].getsockname()[1]}/spawn"
    yield engine
    server.close()


async def test_webhook_policy_gate_allows_on_200_allow_true(engine):
    gate = WebhookAgentSpawnPolicyGate(engine.url)
    assert await gate.intercept_spawn("agent_123", "config.yaml", {"worker_type": "shell"}) is True

    [(line, headers, body)] = engine.requests
    assert line == "POST /spawn HTTP/1.1"
    assert headers["host"].startswith("policy.example:")
    assert headers["content-type"] == "application/json"
    assert json.loads(body) == {
        "agent_id": "agent_123",
        "config_path": "config.yaml",
        "raw_config": {"worker_type": "shell"},
    }
    # No secret on this gate, so the request is unsigned.
    assert "x-signature" not in headers


async def test_webhook_policy_gate_signs_body_when_secret_set(engine):
    engine.secret = "s3cret"  # pragma: allowlist secret
    gate = WebhookAgentSpawnPolicyGate(engine.url, secret="s3cret")  # pragma: allowlist secret
    assert await gate.intercept_spawn("a1", "c", {"k": "v"}) is True
    [(_line, headers, body)] = engine.requests
    assert headers["x-signature"] == "sha256=" + hmac.new(b"s3cret", body, hashlib.sha256).hexdigest()


@pytest.mark.parametrize(
    ("secret", "signs"), [("", None), ("another", None), ("s3cret", b'{"allow": false}')], ids=["none", "key", "body"]
)
async def test_webhook_policy_gate_believes_only_an_answer_that_is_signed(engine, secret, signs):
    """Whoever sits in between cannot answer for the policy engine."""
    engine.secret, engine.signs = secret, signs
    gate = WebhookAgentSpawnPolicyGate(engine.url, secret="s3cret")  # pragma: allowlist secret
    assert await gate.intercept_spawn("a1", "c", {}) is False


@pytest.mark.parametrize("allow", ['"false"', '"true"', "1", "[false]", "null", "false"])
async def test_webhook_policy_gate_allows_only_json_true(engine, allow):
    """A truthy value is not a decision: ``"false"`` is a non-empty string."""
    engine.body = b'{"allow": %s}' % allow.encode()
    assert await WebhookAgentSpawnPolicyGate(engine.url).intercept_spawn("a1", "c", {}) is False


@pytest.mark.parametrize("body", [b"", b"[]", b"yes", b'{"allow": true}'.ljust((1 << 20) + 1)])
async def test_webhook_policy_gate_rejects_an_answer_it_cannot_use(engine, body):
    engine.body = body
    assert await WebhookAgentSpawnPolicyGate(engine.url).intercept_spawn("a1", "c", {}) is False


@pytest.mark.parametrize("status", ["201 Created", "302 Found", "307 Temporary Redirect", "503 Unavailable"])
async def test_webhook_policy_gate_takes_only_a_200_and_follows_nothing(engine, status):
    engine.status = status
    engine.headers = f"Location: {engine.url}\r\n"
    assert await WebhookAgentSpawnPolicyGate(engine.url).intercept_spawn("a1", "c", {}) is False
    assert len(engine.requests) == 1


async def test_webhook_policy_gate_never_dials_a_metadata_address(engine, monkeypatch):
    monkeypatch.setattr(
        "provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1", "169.254.169.254"))
    )
    assert await WebhookAgentSpawnPolicyGate(engine.url).intercept_spawn("a1", "c", {}) is False
    assert engine.requests == []


async def test_webhook_policy_gate_goes_through_the_configured_proxy(engine):
    proxy = engine.url.replace("policy.example", "127.0.0.1").removesuffix("/spawn")
    gate = WebhookAgentSpawnPolicyGate("http://engine.invalid/spawn", egress_proxy_url=proxy)
    assert await gate.intercept_spawn("a1", "c", {}) is True
    assert engine.requests[0][0] == "POST http://engine.invalid/spawn HTTP/1.1"


async def test_webhook_policy_gate_waits_no_longer_than_its_timeout(monkeypatch):
    async def trickle(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        writer.write(b"HTTP/1.1 200 OK\r\n\r\n")
        with contextlib.suppress(ConnectionError):
            while not writer.is_closing():
                writer.write(b" ")
                await writer.drain()
                await asyncio.sleep(0.02)

    server = await asyncio.start_server(trickle, "127.0.0.1", 0)
    warning = MagicMock()
    monkeypatch.setattr("provide.uterm.manager.ext.logger", MagicMock(warning=warning))
    host = f"127.0.0.1:{server.sockets[0].getsockname()[1]}"
    gate = WebhookAgentSpawnPolicyGate(f"http://user:hunter2@{host}/spawn", timeout_s=0.2)
    assert await asyncio.wait_for(gate.intercept_spawn("a1", "c", {}), timeout=10) is False
    server.close()
    warning.assert_called_once_with(
        "spawn_policy_webhook_failed url=%s error=%s", f"http://***@{host}/spawn", "timed out"
    )


def test_the_proxy_setting_is_checked_and_shown_without_its_credentials():
    with pytest.raises(ValueError, match="egress_proxy_url must use http or https"):
        ManagerConfig(egress_proxy_url="socks5://proxy.example:1080")
    config = ManagerConfig(egress_proxy_url="http://user:hunter2@proxy.example:3128")
    assert config.egress_proxy_url == "http://user:hunter2@proxy.example:3128"  # pragma: allowlist secret
    assert config.model_dump()["egress_proxy_url"] == "http://***@proxy.example:3128"
    assert "hunter2" not in repr(config)
    assert ManagerConfig(egress_proxy_url=None).egress_proxy_url is None
