#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Configured external workers follow hub presence and never spawn a connector."""

from __future__ import annotations

import time
from pathlib import Path
from unittest.mock import AsyncMock, patch

import pytest

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.routes.rest_workerctl import _set_input_mode
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.registry import SessionRegistry, SessionValidationError


@pytest.mark.asyncio
async def test_external_worker_session() -> None:
    hub = TermHub()
    registry = SessionRegistry([], hub=hub, public_base_url="http://localhost", recording=RecordingConfig())
    opts = {"connector_type": "external", "auto_start": True, "input_mode": "open"}
    for invalid in (
        {"session_id": "_bad"},
        {"session_id": "a" * 65},
        {"session_id": "test", "connector_config": {"a": 1}},
    ):
        with pytest.raises(SessionValidationError, match="external"):
            await registry.create_session({**opts, **invalid})
    status = await registry.create_session({"session_id": "worker-1", **opts})
    assert hub.external_worker is not None
    assert hub.external_worker("worker-1") is True
    assert hub.external_worker("absent") is False
    assert not status.connected and not status.auto_start
    assert status.lifecycle_state == "stopped" and status.input_mode == "hijack"
    assert not (await registry.start_session("worker-1")).connected
    ws = AsyncMock()
    await hub.register_worker("worker-1", ws)
    await hub.set_worker_hello("worker-1", "open")
    state = hub.registry.get("worker-1")
    assert state is not None and state.input_mode == "hijack"
    for action in (registry.start_session, registry.stop_session, registry.restart_session):
        status = await action("worker-1")
        assert status.connected and status.lifecycle_state == "running"
    assert (await registry.set_mode("worker-1", "open")).input_mode == "hijack"
    updated = await registry.update_session("worker-1", {"input_mode": "open", "auto_start": True})
    assert not updated.auto_start and updated.input_mode == "hijack"
    with pytest.raises(SessionValidationError, match="external"):
        await registry.update_session("worker-1", {"connector_config": {"cmd": "test"}})
    result = await _set_input_mode(hub, "worker-1", "open")
    assert result["input_mode"] == "hijack"
    acquired, _ = await hub.try_acquire_rest_hijack(
        "worker-1", owner="alice", lease_s=30, hijack_id="lease", now=time.time()
    )
    assert acquired
    await hub.deregister_worker("worker-1", ws)
    assert not (await registry.get_session("worker-1")).connected


def test_external_config() -> None:
    session = SessionDefinition(session_id="A" * 64, connector_type="external")
    assert not session.auto_start and session.input_mode == "hijack"
    with pytest.raises(ValueError, match="external"):
        SessionDefinition.model_validate({"session_id": "shell", "connector_type": "external", "cmd": "test"})


@pytest.mark.asyncio
async def test_external_recording_tracks_current_worker(tmp_path: Path) -> None:
    hub = TermHub()
    registry = SessionRegistry(
        [],
        hub=hub,
        public_base_url="http://localhost",
        recording=RecordingConfig(directory=tmp_path, enabled_by_default=True),
    )
    with patch.object(hub, "set_input_mode", wraps=hub.set_input_mode) as set_mode:
        await registry.create_session({"session_id": "outside", "connector_type": "external"})
    set_mode.assert_awaited_once_with("outside", "hijack")
    runtime = registry.get_runtime("outside")
    assert runtime is not None
    current = AsyncMock()
    await hub.register_worker("outside", current)
    await runtime.record_external(AsyncMock(), {"type": "term", "data": "stale"})
    await runtime.record_external(AsyncMock(), None)
    await registry.create_session({"session_id": "local", "connector_type": "shell", "auto_start": False})
    local = registry.get_runtime("local")
    assert local is not None
    await local.record_external(current, {"type": "term", "data": "ignored"})
    assert not await registry.recording_entries("local")
    await runtime.record_external(current, {"type": "term", "data": "current"})
    await runtime.record_external(current, {"type": "snapshot", "screen": "current", "ansi_repaint": "never-persist"})
    await hub.deregister_worker("outside", current)
    await runtime.record_external(current, None)
    entries = await registry.recording_entries("outside")
    assert "stale" not in str(entries) and "never-persist" not in str(entries)
    assert any(entry["data"].get("screen") == "current" for entry in entries)
    assert any(entry["data"].get("data") == "current" for entry in entries)


@pytest.mark.asyncio
async def test_registration_before_external_session_applies_mode_to_the_matching_worker() -> None:
    hub = TermHub()
    registry = SessionRegistry([], hub=hub, public_base_url="http://localhost", recording=RecordingConfig())
    ws = AsyncMock()
    await hub.register_worker("outside", ws)
    await hub.set_worker_hello("outside", "open")
    state = hub.registry.get("outside")
    assert state is not None and state.input_mode == "open"
    with patch.object(hub, "set_input_mode", wraps=hub.set_input_mode) as set_mode:
        await registry.create_session({"session_id": "outside", "connector_type": "external"})
    set_mode.assert_awaited_once_with("outside", "hijack")
    assert state.input_mode == "hijack"
    await hub.deregister_worker("outside", ws)
