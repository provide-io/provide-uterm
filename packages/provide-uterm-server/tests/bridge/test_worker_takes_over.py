#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Two workers of one id do not displace each other for ever: the later one stays, the other gives up."""

from __future__ import annotations

import asyncio
from collections.abc import Callable
from types import SimpleNamespace
from typing import Any
from unittest.mock import patch

import pytest

from provide.uterm.bridge.contracts import WORKER_REPLACED_CLOSE_CODE
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.worker_link import TermBridge
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.runtime import HostedSessionRuntime

_TIMEOUT_S = 5.0
#: Several times as long as a worker of these tests waits before it comes back.
_QUIET_S = 0.5


@pytest.fixture(autouse=True)
def _come_back_at_once(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(TermBridge, "_RECONNECT_BACKOFF", (0.05,))


class _Arrivals:
    """Who registered, in order: the test's own record of every registration."""

    def __init__(self, hub: TermHub) -> None:
        self.count = 0
        register = hub.register_worker

        async def counted(*args: Any, **kwargs: Any) -> bool:
            self.count += 1
            return await register(*args, **kwargs)

        self.patch = patch.object(hub, "register_worker", counted)


async def _until(condition: Callable[[], bool]) -> None:
    async with asyncio.timeout(_TIMEOUT_S):
        while not condition():
            await asyncio.sleep(0.01)


def _bridge(base_url: str) -> TermBridge:
    return TermBridge(SimpleNamespace(session=None), "w1", base_url)


def _hosted(base_url: str) -> HostedSessionRuntime:
    definition = SessionDefinition(session_id="w1", display_name="w", connector_type="shell", auto_start=False)
    return HostedSessionRuntime(definition, public_base_url=base_url, recording=RecordingConfig())


async def test_a_hosted_session_gives_way_and_says_why(live_hub: tuple[TermHub, str]) -> None:
    hub, base_url = live_hub
    hosted, other = _hosted(base_url), _bridge(base_url)
    with (arrivals := _Arrivals(hub)).patch:
        await hosted.start()
        await _until(lambda: hosted.status().lifecycle_state == "running")
        await other.start()
        try:
            await _until(lambda: hosted.status().lifecycle_state == "stopped")
            assert hosted.status().last_error == "another worker took over this session"
            assert not hosted.status().connected
            await asyncio.sleep(_QUIET_S)
            assert arrivals.count == 2
            state = hub.registry.get("w1")
            assert state is not None
            assert state.worker_ws is not None
        finally:
            await other.stop()
            await hosted.stop()


async def test_a_worker_gives_way_to_a_hosted_session(live_hub: tuple[TermHub, str]) -> None:
    hub, base_url = live_hub
    hosted, other = _hosted(base_url), _bridge(base_url)
    with (arrivals := _Arrivals(hub)).patch:
        await other.start()
        await _until(lambda: arrivals.count == 1)
        await hosted.start()
        try:
            await _until(lambda: other._task is not None and other._task.done())
            await asyncio.sleep(_QUIET_S)
            assert arrivals.count == 2
            assert (hosted.status().lifecycle_state, hosted.status().connected) == ("running", True)
        finally:
            await other.stop()
            await hosted.stop()


async def test_a_worker_whose_connection_is_lost_comes_back(live_hub: tuple[TermHub, str]) -> None:
    hub, base_url = live_hub
    worker = _bridge(base_url)
    with (arrivals := _Arrivals(hub)).patch:
        await worker.start()
        try:
            await _until(lambda: arrivals.count == 1)
            assert await hub.disconnect_worker("w1")
            await _until(lambda: arrivals.count == 2)
        finally:
            await worker.stop()


def test_the_code_is_one_that_applications_may_use() -> None:
    assert 4000 <= WORKER_REPLACED_CLOSE_CODE <= 4999
