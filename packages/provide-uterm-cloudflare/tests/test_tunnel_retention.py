#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Only a finished tunnel is due for removal."""

from __future__ import annotations

import time
from typing import cast

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Registry, Socket, bearer
from provide.uterm.cloudflare.cf_types import CFWebSocket

from provide.uterm.tunnel.protocol import CHANNEL_DATA, encode_frame


def _edge() -> Edge:
    return Edge(registry=Registry({"s1": {"visibility": "public"}}), SESSION_RETENTION_S="10")


async def _agent(edge: Edge) -> Socket:
    return await edge.join("/tunnel/s1", bearer(WORKER_BEARER))


@pytest.mark.parametrize("setting", ["0", "-1", "1.1", "oops", "2147483648", ""])
def test_bad_retention(setting: str) -> None:
    with pytest.raises(ValueError, match="SESSION_RETENTION_S"):
        Edge(SESSION_RETENTION_S=setting)


async def test_screen_ends_at_close_and_session_expires_after_sleep(monkeypatch: pytest.MonkeyPatch) -> None:
    edge = _edge()
    now = time.time()
    monkeypatch.setattr(time, "time", lambda: now)
    agent = await _agent(edge)
    await edge.runtime.webSocketMessage(cast("CFWebSocket", agent), encode_frame(CHANNEL_DATA, b"hello"))
    assert edge.runtime.last_snapshot
    await edge.hang_up(agent)
    assert edge.runtime.last_snapshot is None
    edge.wake()
    now += 9
    await edge.runtime.alarm()
    assert edge.registry.entry("s1")
    now += 1
    await edge.runtime.alarm()
    assert edge.registry.entry("s1") is None
    assert edge.wake().lifecycle_state == "deleted"


async def test_reconnect_restarts_retention(monkeypatch: pytest.MonkeyPatch) -> None:
    edge = _edge()
    now = time.time()
    monkeypatch.setattr(time, "time", lambda: now)
    old = await _agent(edge)
    await edge.hang_up(old)
    now += 8
    new = await _agent(edge)
    await edge.hang_up(old)
    now += 2
    await edge.runtime.alarm()
    assert edge.registry.entry("s1")
    await edge.hang_up(new)
    await edge.runtime.alarm()
    assert edge.registry.entry("s1")
    now += 10
    await edge.runtime.alarm()
    assert edge.registry.entry("s1") is None


async def test_failed_delete_is_retried(monkeypatch: pytest.MonkeyPatch) -> None:
    edge = _edge()
    now = time.time()
    monkeypatch.setattr(time, "time", lambda: now)
    await edge.hang_up(await _agent(edge))
    now += 10

    async def fail(_key: str) -> None:
        raise RuntimeError("unavailable")

    with monkeypatch.context() as patch:
        patch.setattr(edge.registry, "delete", fail)
        await edge.runtime.alarm()
    assert edge.registry.entry("s1")
    now += 60
    await edge.runtime.alarm()
    assert edge.registry.entry("s1") is None


async def test_stale_alarm_cannot_remove_an_active_tunnel_after_sleep() -> None:
    edge = _edge()
    await _agent(edge)
    edge.runtime.store.save_tunnel_invite_state("s1", {"_tunnel_due": time.time()})
    await edge.wake().alarm()
    assert edge.registry.entry("s1")


async def test_expiry_without_registry_still_fences_a_late_worker() -> None:
    edge = _edge()
    await edge.hang_up(await _agent(edge))
    runtime = edge.wake()
    runtime.env.SESSION_REGISTRY = None
    runtime.store.save_tunnel_invite_state("s1", {"_tunnel_due": time.time() - 1})
    await runtime.alarm()
    late = Socket()
    assert not await runtime.register_worker_socket(cast("CFWebSocket", late))
    assert late.closed == (1001, "session deleted")
    assert edge.wake().lifecycle_state == "deleted"
