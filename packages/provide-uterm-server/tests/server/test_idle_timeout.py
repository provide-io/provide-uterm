#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for session inactivity timeout sweep logic."""

from __future__ import annotations

import asyncio
import time
from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from provide.uterm.server.app import factory_sweeps
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.models import WorkerTermState
from provide.uterm.server.models import ServerConfig


@pytest.fixture
def hub() -> TermHub:
    return TermHub()


# ---------------------------------------------------------------------------
# touch_activity
# ---------------------------------------------------------------------------


async def test_touch_activity_updates_timestamp(hub: TermHub) -> None:
    """touch_activity should update last_activity_at for a registered worker."""
    st = WorkerTermState()
    st.last_activity_at = 1000.0
    hub.registry._workers["w1"] = st

    with patch("time.monotonic", return_value=2000.0):
        await hub.touch_activity("w1")

    assert st.last_activity_at == 2000.0


async def test_touch_activity_noop_for_unknown_worker(hub: TermHub) -> None:
    """touch_activity should not raise for an unknown worker_id."""
    await hub.touch_activity("nonexistent")  # should not raise


# ---------------------------------------------------------------------------
# sweep_idle_sessions
# ---------------------------------------------------------------------------


async def _run_sweep_once(hub: TermHub, timeout_s: int) -> MagicMock:
    """Have the sweeper look once. Returns its log."""
    pauses = AsyncMock(side_effect=[None, asyncio.CancelledError])
    with (
        patch.object(factory_sweeps, "asyncio", SimpleNamespace(sleep=pauses)),
        patch.object(factory_sweeps, "logger") as log,
        pytest.raises(asyncio.CancelledError),
    ):
        await factory_sweeps.sweep_idle_sessions(config=ServerConfig(session_idle_timeout_s=timeout_s), hub=hub)
    pauses.assert_awaited_with(60)
    return log


def _worker(hub: TermHub, worker_id: str, *, silent_s: float) -> WorkerTermState:
    st = WorkerTermState()
    st.worker_ws = AsyncMock()
    st.last_activity_at = time.monotonic() - silent_s
    hub.registry.put(worker_id, st)
    return st


async def test_idle_session_disconnected_after_timeout(hub: TermHub) -> None:
    """A worker idle beyond timeout_s with no browsers is disconnected, and the log says for how long it was."""
    _worker(hub, "idle-1", silent_s=600)
    log = await _run_sweep_once(hub, timeout_s=300)
    assert hub.registry.get("idle-1") is None
    log.info.assert_called_once_with("session_idle_timeout worker_id=%s idle_s=%d", "idle-1", 600)


async def test_active_session_not_disconnected(hub: TermHub) -> None:
    st = _worker(hub, "active-1", silent_s=290)
    await _run_sweep_once(hub, timeout_s=300)
    assert hub.registry.get("active-1") is st


async def test_timeout_disabled_when_zero(hub: TermHub) -> None:
    st = _worker(hub, "old-1", silent_s=99999)
    await _run_sweep_once(hub, timeout_s=0)
    assert hub.registry.get("old-1") is st


async def test_session_with_browsers_not_disconnected(hub: TermHub) -> None:
    st = _worker(hub, "has-browser", silent_s=600)
    st.browsers[AsyncMock()] = "viewer"
    await _run_sweep_once(hub, timeout_s=300)
    assert hub.registry.get("has-browser") is st


async def test_sweep_resilient_to_per_worker_errors(hub: TermHub) -> None:
    """If disconnecting one worker fails, others are still processed."""
    _worker(hub, "fail-1", silent_s=600)
    _worker(hub, "ok-1", silent_s=600)
    disconnect = hub.disconnect_worker

    async def fails_for_one(worker_id: str) -> bool:
        if worker_id == "fail-1":
            raise RuntimeError("simulated failure")
        return await disconnect(worker_id)

    with patch.object(hub, "disconnect_worker", fails_for_one):
        log = await _run_sweep_once(hub, timeout_s=300)
    assert hub.registry.get("ok-1") is None
    log.exception.assert_called_once_with("session_idle_timeout_error worker_id=%s", "fail-1")


async def test_activity_updated_on_worker_data() -> None:
    """WorkerTermState.last_activity_at should have a default from time.monotonic."""
    before = time.monotonic()
    st = WorkerTermState()
    after = time.monotonic()
    assert before <= st.last_activity_at <= after


async def test_config_default_idle_timeout() -> None:
    """ServerConfig.session_idle_timeout_s defaults to 0 (disabled)."""
    cfg = ServerConfig()
    assert cfg.session_idle_timeout_s == 0


async def test_config_custom_idle_timeout() -> None:
    """ServerConfig.session_idle_timeout_s can be set to a positive value."""
    cfg = ServerConfig(session_idle_timeout_s=300)
    assert cfg.session_idle_timeout_s == 300
