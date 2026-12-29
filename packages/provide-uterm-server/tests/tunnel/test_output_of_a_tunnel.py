#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a tunnel shows is its session's output, and is kept and counted like any worker's."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.uterm.client import connect_test_ws
from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge.hub import EventBus, TermHub
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.protocol import CHANNEL_CONTROL, CHANNEL_DATA, encode_frame

pytestmark = pytest.mark.timeout(60)

CORPUS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts/testdata/workerframes_golden.json").read_text(encoding="utf-8")
)
CHARS = CORPUS["event_chars"]
A_KEY = "AKIA" + "ABCDEFGH" * 2
OUTPUT = ["$ ls\r\n", "é😀", f"id {A_KEY}!", "x" * (CHARS + 1), "-" * (CHARS - 10) + A_KEY]


def _what_comes_of(door: str, output: list[str]) -> tuple[list[Any], list[Any], list[Any]]:
    """The events, what the event bus had, and what a viewer saw of *output*."""
    bus = EventBus()
    hub = TermHub(
        resolve_browser_role=lambda _ws, _id: "operator",
        allow_workers_without_token=True,
        max_event_data_chars=CHARS,
        event_bus=bus,
    )
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    heard: list[Any] = []

    async def listen(ready: Any) -> None:
        async with bus.watch("w1", event_types=["term"]) as events:
            ready.set()
            while len(heard) < len(output):
                event = await events.queue.get()
                heard.append((event["seq"], event["data"]))

    seen: list[Any] = []
    path = "/ws/worker/w1/term" if door == "worker" else "/tunnel/w1"
    with TestClient(app) as client, client.websocket_connect(path) as worker:
        assert client.portal is not None
        ready = client.portal.call(asyncio.Event)
        listening = client.portal.start_task_soon(listen, ready)
        client.portal.call(ready.wait)
        with connect_test_ws(client, "/ws/browser/w1/term") as viewer:
            while viewer.receive_json()["type"] != "hijack_state":
                pass
            for text in output:
                if door == "worker":
                    worker.send_text(text)
                else:
                    worker.send_bytes(encode_frame(CHANNEL_DATA, text.encode()))
            hello = {"type": "worker_hello", "input_mode": "open"}
            if door == "worker":
                worker.send_text(encode_control_frame(hello))
            else:
                worker.send_bytes(encode_frame(CHANNEL_CONTROL, json.dumps(hello | {"type": "open"}).encode()))
            while (frame := viewer.receive_json())["type"] == "term":
                seen.append(frame["data"])
            kept = [event for event in hub.registry.require("w1").events if event["type"] == "term"]
        listening.result(timeout=5)
    return [(event["seq"], event["data"]) for event in kept], heard, seen


def test_it_is_kept_as_a_workers_is() -> None:
    kept, heard, seen = _what_comes_of("tunnel", OUTPUT)
    assert (kept, heard, seen) == _what_comes_of("worker", OUTPUT)
    texts = [data["data"] for _, data in kept]
    assert texts[:2] == OUTPUT[:2]
    assert heard == kept
    assert not any(A_KEY[:10] in text for text in texts)
    assert max(map(len, texts)) == CHARS


@pytest.mark.parametrize("row", CORPUS["tunnel_data"], ids=lambda row: row["name"])
def test_what_is_kept_is_what_was_shown(row: dict[str, Any]) -> None:
    if "key" in row["name"] or "more than" in row["name"]:
        assert row["kept"] != row["shown"]
        assert A_KEY[:10] not in row["kept"]
    else:
        assert row["kept"] == row["shown"]


def test_a_tunnel_is_not_idle_while_it_shows_something() -> None:
    counts = {(row["door"], row["name"]): row["counts"] for row in CORPUS["activity"]}
    assert counts == {
        ("worker", "it connects"): True,
        ("worker", "output"): True,
        ("worker", "a screen"): False,
        ("tunnel", "it connects"): True,
        ("tunnel", "output"): True,
        ("tunnel", "output of another channel"): True,
        ("tunnel", "a request"): True,
        ("tunnel", "a request that nobody can be sent"): False,
        ("tunnel", "a screen"): False,
        ("tunnel", "the size of the terminal"): False,
    }


def test_late_viewer_gets_the_active_share_with_redaction() -> None:
    from provide.uterm.server.bridge.hub.ext import RedactionRule

    class Rules:
        async def get_redaction_rules(self, _context: Any) -> list[RedactionRule]:
            return [RedactionRule(pattern="hidden", replacement="***")]

    hub = TermHub(
        resolve_browser_role=lambda _ws, _id: "viewer", allow_workers_without_token=True, output_policy_gate=Rules()
    )
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    with TestClient(app) as client, connect_test_ws(client, "/ws/browser/w1/term") as first:
        with client.websocket_connect("/tunnel/w1") as agent:
            while first.receive_json()["type"] != "worker_connected":
                pass
            data = "hidden é界🙂".encode()
            for chunk in [data[:-2], data[-2:]]:
                agent.send_bytes(encode_frame(CHANNEL_DATA, chunk))
            agent.send_bytes(encode_frame(CHANNEL_CONTROL, json.dumps({"type": "open"}).encode()))
            while first.receive_json()["type"] != "hijack_state":
                pass
            state = hub.registry.require("w1")
            assert state.last_snapshot is not None
            assert state.last_snapshot["screen"] == "hidden é界🙂"
            with connect_test_ws(client, "/ws/browser/w1/term") as late:
                assert late.receive_json()["type"] == "hello"
                assert late.receive_json()["type"] == "hijack_state"
                snapshot = late.receive_json()
                assert snapshot["type"] == "snapshot"
                assert snapshot["screen"] == "*** é界🙂"
                assert "hidden" not in str(snapshot)
            assert not any(event["type"] == "snapshot" for event in state.events)
        while first.receive_json()["type"] != "worker_disconnected":
            pass
        assert state.last_snapshot is None


async def test_only_the_current_agent_can_supply_the_share_screen() -> None:
    from unittest.mock import AsyncMock

    from provide.uterm.tunnel.fastapi_routes import SHARE_SCREEN_CHARS, _show

    hub = TermHub(allow_workers_without_token=True)
    first, second = AsyncMock(), AsyncMock()
    await hub.register_worker("one", first, is_tunnel_worker=True)
    await _show(hub, "one", "old", first)
    await hub.register_worker("one", second, is_tunnel_worker=True)
    assert await hub.get_last_snapshot("one") is None
    await _show(hub, "one", "🙂" * (SHARE_SCREEN_CHARS + 1), second)
    await _show(hub, "one", "stale", first)
    await _show(hub, "other", "more", first)
    await hub.deregister_worker("one", first)
    assert (await hub.get_last_snapshot("one"))["screen"] == "🙂" * SHARE_SCREEN_CHARS
    assert await hub.get_last_snapshot("other") is None
    await hub.register_worker("one", AsyncMock())
    assert await hub.get_last_snapshot("one") is None
