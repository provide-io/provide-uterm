#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The output policy of the reader's role covers events, not only the live screen.

The event ring, the long-poll, the SSE stream, the hijack events route and the
session webhooks all carry what the terminal showed. Each used to hand it out
with the server's own redaction only.
"""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import Any
from unittest.mock import AsyncMock, patch

import httpx2
import pytest

from provide.uterm.server.app import create_server_app
from provide.uterm.server.bridge.hub.ext import PolicyContext, RedactionRule
from provide.uterm.server.config import config_from_mapping

_HIDDEN = "SECRET-1"
_SCREEN = f"code {_HIDDEN}"


class _Policy:
    """Hides ``SECRET-n`` from everyone but an admin."""

    async def get_redaction_rules(self, context: PolicyContext) -> list[RedactionRule]:
        assert context.action == "output"
        assert context.worker_id == "s1"
        return [] if context.role == "admin" else [RedactionRule(pattern=r"SECRET-\d", replacement="[hidden]")]


def _as(role: str) -> dict[str, str]:
    return {"X-Uterm-Principal": f"{role}-user", "X-Uterm-Role": role}


@pytest.fixture()
def app() -> Any:
    built = create_server_app(
        config_from_mapping(
            {
                "auth": {
                    "mode": "header",
                    "header_mode_acknowledged": True,
                    "worker_bearer_token": "test-bearer-token-32-chars-long-x",
                },
                "sessions": [
                    {"session_id": "s1", "connector_type": "shell", "auto_start": False, "owner": "operator-user"}
                ],
            }
        ),
        api_only=True,
    )
    built.state.uterm_hub._output_policy_gate = _Policy()
    return built


@asynccontextmanager
async def _client(app: Any) -> AsyncIterator[httpx2.AsyncClient]:
    transport = httpx2.ASGITransport(app=app)
    async with httpx2.AsyncClient(transport=transport, base_url="http://127.0.0.1") as client:
        yield client


async def _publish(hub: Any) -> None:
    await hub.append_event("s1", "term", {"data": _SCREEN})
    await hub.commit_snapshot_event(
        "s1",
        {
            "type": "snapshot",
            "screen": _SCREEN,
            "raw_tail": _SCREEN,
            "prompt_detected": {"prompt_id": "login", "matched": _SCREEN},
        },
    )
    await hub.append_event("s1", "analysis", {"formatted": _SCREEN})
    await hub.append_event("s1", "annotation", {"pattern": {"text": _SCREEN}})
    await hub.append_event("s1", "hijack_step", {"owner": "alice"})


async def _when_watched(app: Any, *, then_close: bool = False) -> None:
    """Publish once somebody is subscribed."""
    hub = app.state.uterm_hub
    async with asyncio.timeout(30):
        while not hub.event_bus.subscriber_count("s1"):
            await asyncio.sleep(0.005)
    await _publish(hub)
    if then_close:
        hub.event_bus.close()


def _check(events: list[dict[str, Any]], role: str) -> None:
    """All five came, and only the admin's copy says what was hidden."""
    shown = _SCREEN if role == "admin" else "code [hidden]"
    assert [event["type"] for event in events] == ["term", "snapshot", "analysis", "annotation", "hijack_step"]
    term, snapshot, analysis, annotation, step = (event["data"] for event in events)
    assert term == {"data": shown}
    assert snapshot["screen"] == snapshot["raw_tail"] == snapshot["prompt_detected"]["matched"] == shown
    assert snapshot["type"] == "snapshot"
    assert snapshot["prompt_id"] == "login"
    assert analysis == {"formatted": shown}
    assert annotation == {"pattern": {"text": shown}}
    assert step == {"owner": "alice"}


@pytest.mark.parametrize("role", ["viewer", "operator", "admin"])
class TestEveryReader:
    async def test_recent_events(self, app: Any, role: str) -> None:
        await app.state.uterm_hub.register_worker("s1", AsyncMock())
        await _publish(app.state.uterm_hub)
        async with _client(app) as client:
            answer = await client.get("/api/sessions/s1/events", headers=_as(role))
        _check(answer.json(), role)

    async def test_long_poll(self, app: Any, role: str) -> None:
        await app.state.uterm_hub.register_worker("s1", AsyncMock())
        async with _client(app) as client:
            answer, _ = await asyncio.gather(
                client.get("/api/sessions/s1/events/watch?max_events=5", headers=_as(role)), _when_watched(app)
            )
        _check(answer.json()["events"], role)

    async def test_long_poll_without_a_bus(self, app: Any, role: str) -> None:
        hub = app.state.uterm_hub
        hub.event_bus = None
        await hub.register_worker("s1", AsyncMock())
        await _publish(hub)
        async with _client(app) as client:
            answer = await client.get("/api/sessions/s1/events/watch?max_events=5", headers=_as(role))
        _check(answer.json()["events"], role)

    async def test_stream(self, app: Any, role: str) -> None:
        await app.state.uterm_hub.register_worker("s1", AsyncMock())
        async with _client(app) as client:
            answer, _ = await asyncio.gather(
                client.get("/api/sessions/s1/events/stream", headers=_as(role)), _when_watched(app, then_close=True)
            )
        events = [json.loads(chunk.removeprefix("data: ")) for chunk in answer.text.strip().split("\n\n")]
        assert events.pop() == {"type": "worker_disconnected"}
        _check(events, role)

    @pytest.mark.parametrize(("pattern", "seen"), [("SECRET", {"admin"}), ("hidden", {"viewer", "operator"})])
    async def test_a_pattern_does_not_tell_what_is_hidden(
        self, app: Any, role: str, pattern: str, seen: set[str]
    ) -> None:
        await app.state.uterm_hub.register_worker("s1", AsyncMock())
        async with _client(app) as client:
            # The one that shall come may take its time, on a busy machine.
            wait = f"max_events=1&timeout_ms={30_000 if role in seen else 200}"
            watch = client.get(f"/api/sessions/s1/events/watch?{wait}&pattern={pattern}", headers=_as(role))
            answer, _ = await asyncio.gather(watch, _when_watched(app))
            stream = client.get(f"/api/sessions/s1/events/stream?pattern={pattern}", headers=_as(role))
            streamed, _ = await asyncio.gather(stream, _when_watched(app, then_close=True))
        expected = ["snapshot"] if role in seen else []
        assert [event["type"] for event in answer.json()["events"]] == expected
        assert streamed.text.count('"screen"') == len(expected)


@pytest.mark.parametrize("role", ["operator", "admin"])
async def test_hijack_events(app: Any, role: str) -> None:
    await app.state.uterm_hub.register_worker("s1", AsyncMock())
    async with _client(app) as client:
        lease = await client.post("/worker/s1/hijack/acquire", json={"lease_s": 60}, headers=_as("admin"))
        hijack_id = lease.json()["hijack_id"]
        after = app.state.uterm_hub.registry.get("s1").event_seq
        await _publish(app.state.uterm_hub)
        answer = await client.get(f"/worker/s1/hijack/{hijack_id}/events?after_seq={after}", headers=_as(role))
    _check(answer.json()["events"], role)


async def _webhook_deliveries(app: Any, role: str, publish: Any, **body: Any) -> list[dict[str, Any]]:
    await app.state.uterm_hub.register_worker("s1", AsyncMock())
    manager = app.state.uterm_webhooks
    with patch.object(manager, "_deliver", AsyncMock()) as deliver:
        async with _client(app) as client:
            answer = await client.post(
                "/api/sessions/s1/webhooks", json={"url": "https://93.184.216.34/in", **body}, headers=_as(role)
            )
            assert answer.status_code == 200, answer.text
            await publish()
            await asyncio.wait_for(asyncio.gather(*manager._tasks.values()), timeout=5)
    await manager.shutdown()
    return [call.args[1] for call in deliver.await_args_list]


@pytest.mark.parametrize("role", ["operator", "admin"])
async def test_a_webhook_sees_what_whoever_registered_it_may(app: Any, role: str) -> None:
    async def publish() -> None:
        await _when_watched(app, then_close=True)

    _check(await _webhook_deliveries(app, role, publish), role)


@pytest.mark.parametrize(("pattern", "seen"), [("SECRET", 0), ("hidden", 1)])
async def test_a_webhook_pattern_does_not_tell_what_is_hidden(app: Any, pattern: str, seen: int) -> None:
    async def publish() -> None:
        await _when_watched(app, then_close=True)

    assert len(await _webhook_deliveries(app, "operator", publish, pattern=pattern)) == seen


async def test_a_webhook_sends_nothing_while_the_policy_cannot_be_asked(app: Any) -> None:
    """And survives it: the events after the outage arrive."""
    gate = app.state.uterm_hub._output_policy_gate

    async def publish() -> None:
        with patch.object(gate, "get_redaction_rules", AsyncMock(side_effect=RuntimeError("down"))):
            await _when_watched(app)
            await asyncio.sleep(0.05)
        await _when_watched(app, then_close=True)

    events = await _webhook_deliveries(app, "operator", publish)
    # A step carries no terminal content, so no rule is needed for it.
    assert events.pop(0)["type"] == "hijack_step"
    _check(events, "operator")
