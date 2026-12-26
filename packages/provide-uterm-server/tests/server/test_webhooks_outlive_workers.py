#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session's webhook goes on with the session's next worker, and one that no event reaches is refused."""

from __future__ import annotations

import asyncio
from typing import Any
from unittest.mock import AsyncMock

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.bridge.hub import EventBus, TermHub
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.webhooks import WebhookManager

HOOK = "https://93.184.216.34/hook"


async def _until(done: Any) -> None:
    async with asyncio.timeout(5):
        while not done():
            await asyncio.sleep(0)


@pytest.mark.parametrize("how", ["deregister", "disconnect"])
async def test_the_next_worker_reports_to_it(how: str, monkeypatch: pytest.MonkeyPatch) -> None:
    """The first worker's end was the webhook's too, and it stayed in the list."""
    hub = TermHub(event_bus=EventBus())
    manager = WebhookManager()
    sending, go_on, delivered = asyncio.Event(), asyncio.Event(), list[str]()

    async def deliver(_cfg: Any, event: dict[str, Any]) -> None:
        sending.set()
        await go_on.wait()
        delivered.append(event["data"]["screen"])

    monkeypatch.setattr(manager, "_deliver", deliver)
    cfg = await manager.register("w1", HOOK, event_types=["snapshot"], event_bus=hub.event_bus)
    assert cfg is not None
    first = AsyncMock()
    await hub.register_worker("w1", first)
    await hub.append_event("w1", "snapshot", {"screen": "one"})
    await sending.wait()
    await (hub.deregister_worker("w1", first) if how == "deregister" else hub.disconnect_worker("w1"))
    await hub.register_worker("w1", AsyncMock())
    # Shown while the last event of the first worker is still on its way.
    await hub.append_event("w1", "snapshot", {"screen": "two"})
    go_on.set()
    await _until(lambda: len(delivered) == 2)
    assert delivered == ["one", "two"]
    assert not manager._tasks[cfg.webhook_id].done()
    await manager.shutdown()
    assert hub.event_bus.subscriber_count("w1") == 0  # type: ignore[union-attr]


async def test_it_ends_with_the_bus() -> None:
    bus = EventBus()
    manager = WebhookManager()
    cfg = await manager.register("w1", HOOK, event_bus=bus)
    assert cfg is not None
    await _until(lambda: bus.subscriber_count("w1"))
    bus.close()
    await _until(manager._tasks[cfg.webhook_id].done)
    await manager.shutdown()


async def test_only_who_asks_for_it_outlives_the_worker() -> None:
    bus = EventBus()
    async with bus.watch("w1") as of_worker, bus.watch("w1", beyond_worker=True) as of_session:
        bus.close_worker("w1")
        assert (of_worker.queue.qsize(), of_session.queue.qsize()) == (1, 0)
        assert bus.subscriber_count("w1") == 1
    assert bus.subscriber_count("w1") == 0
    async with bus.watch("w1"):
        bus.close_worker("w1")
        assert "w1" not in bus._subs


@pytest.mark.parametrize(
    "event_types", [[], [""], ["snapshot", ""], [7], ["snapshot", None], [["snapshot"]], [{}], "snapshot", {}]
)
def test_one_that_no_event_reaches_is_refused(event_types: Any) -> None:
    session = {"session_id": "s1", "connector_type": "shell", "auto_start": False}
    auth = {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40}
    app = create_server_app(config_from_mapping({"auth": auth, "sessions": [session]}), api_only=True)
    headers = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
    client = TestClient(app, headers=headers, raise_server_exceptions=False)
    answer = client.post("/api/sessions/s1/webhooks", json={"url": HOOK, "event_types": event_types})
    assert (answer.status_code, answer.json()["detail"]) == (422, "event_types must be a list of event types")
    assert app.state.uterm_webhooks.list_webhooks("s1") == []


async def test_it_hears_what_happens_right_after_it_is_registered(monkeypatch: pytest.MonkeyPatch) -> None:
    hub, manager, delivered = TermHub(event_bus=EventBus()), WebhookManager(), list[int]()

    async def deliver(_cfg: Any, event: dict[str, Any]) -> None:
        delivered.append(event["seq"])

    monkeypatch.setattr(manager, "_deliver", deliver)
    bus = hub.event_bus
    assert bus is not None
    cfg = await manager.register("w1", HOOK, event_types=["snapshot"], event_bus=bus)
    assert cfg is not None
    # In the same step, so nothing else of the server has run since.
    bus._enqueue("w1", {"type": "snapshot", "seq": 1, "data": {"screen": "$ "}})
    await _until(lambda: delivered)
    assert delivered == [1]
    await manager.shutdown()


@pytest.mark.parametrize("how", ["unregistered", "forgotten", "shut down"])
async def test_one_that_goes_at_once_hears_nothing_more(how: str) -> None:
    """Its task has not begun yet, so nothing in it can see to that."""
    bus, manager = EventBus(), WebhookManager()
    cfg = await manager.register("w1", HOOK, event_bus=bus)
    assert cfg is not None
    assert bus.subscriber_count("w1") == 1
    if how == "unregistered":
        await manager.unregister(cfg.webhook_id)
    elif how == "forgotten":
        manager.forget_session("w1")
    else:
        await manager.shutdown()
    await _until(lambda: bus.subscriber_count("w1") == 0)
