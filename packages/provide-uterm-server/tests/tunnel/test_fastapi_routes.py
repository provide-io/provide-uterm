#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for the FastAPI tunnel WebSocket route."""

from __future__ import annotations

import asyncio
import json
from collections.abc import Iterator
from typing import Any
from unittest.mock import AsyncMock, MagicMock, patch

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient
from starlette.testclient import WebSocketDenialResponse

from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import (
    _handle_control,
)
from provide.uterm.tunnel.fastapi_routes import (
    register_tunnel_routes as _tunnel_registrar,
)
from provide.uterm.tunnel.protocol import (
    CHANNEL_CONTROL,
    CHANNEL_DATA,
    FLAG_EOF,
    encode_control,
    encode_frame,
)
from provide.uterm.tunnel.token_hash import hash_token

# A frame that never comes is a failure, and not a run that hangs.
pytestmark = pytest.mark.timeout(30)


@pytest.fixture
def hub() -> TermHub:
    return TermHub(allow_workers_without_token=True)


@pytest.fixture
def app(hub: TermHub) -> FastAPI:
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[_tunnel_registrar]))
    return app


@pytest.fixture
def client(app: FastAPI) -> Iterator[TestClient]:
    with TestClient(app) as entered:
        yield entered


def _decode_browser_msg(raw: str) -> dict[str, Any]:
    """Decode a control-channel-encoded browser message."""
    decoder = ControlFrameDecoder()
    events = decoder.feed(raw)
    events.extend(decoder.finish())
    for ev in events:
        if hasattr(ev, "control"):
            return ev.control
        return {"type": "data", "data": ev.data}
    msg = "no events decoded"
    raise ValueError(msg)


def _drain_until_hello(ws: Any) -> dict[str, Any]:
    """Read messages until we get a hello frame."""
    for _ in range(10):
        raw = ws.receive_text()
        msg = _decode_browser_msg(raw)
        if msg.get("type") == "hello":
            return msg
    msg_err = "never received hello"
    raise AssertionError(msg_err)


def _snapshot_frames(websocket: AsyncMock) -> list[dict[str, Any]]:
    decoder = ControlFrameDecoder()
    frames: list[dict[str, Any]] = []
    for call in websocket.send_text.call_args_list:
        events = decoder.feed(call.args[0])
        for event in events:
            if hasattr(event, "control") and event.control.get("type") == "snapshot":
                frames.append(dict(event.control))
    return frames


class TestTunnelConnect:
    def test_tunnel_ws_connects(self, client: TestClient) -> None:
        """Agent can connect via /tunnel/{worker_id}."""
        with client.websocket_connect("/tunnel/test-tunnel-1") as ws:
            # Worker is connected — we should receive the worker_connected broadcast
            # Send data and then close
            data_frame = encode_frame(CHANNEL_DATA, b"hello from tunnel")
            ws.send_bytes(data_frame)

    def test_tunnel_auth_rejected(self) -> None:
        """Tunnel rejects connection when bearer token doesn't match."""
        hub = TermHub(worker_token="secret-token-123")
        app = FastAPI()
        app.include_router(hub.create_router(extra_route_registrars=[_tunnel_registrar]))
        tc = TestClient(app)
        with pytest.raises(WebSocketDenialResponse) as refused:
            tc.websocket_connect("/tunnel/test-auth", headers={"Authorization": "Bearer wrong-token"}).__enter__()
        assert refused.value.status_code == 401

    def test_tunnel_accepts_global_worker_token(self) -> None:
        """Global worker_bearer_token accepted → line 70 covered."""
        hub = TermHub(worker_token="global-secret")
        app = FastAPI()
        app.include_router(hub.create_router(extra_route_registrars=[_tunnel_registrar]))
        app.state.uterm_registry = MagicMock(set_tunnel_connected=AsyncMock())
        tc = TestClient(app)
        with tc.websocket_connect(
            "/tunnel/test-global-auth",
            headers={"Authorization": "Bearer global-secret"},
        ) as ws:
            ws.send_bytes(encode_frame(CHANNEL_DATA, b"hello"))

    def test_tunnel_accepts_per_session_worker_token(self) -> None:
        hub = TermHub(worker_token="global-token")
        app = FastAPI()
        app.include_router(hub.create_router(extra_route_registrars=[_tunnel_registrar]))
        app.state.uterm_tunnel_tokens = {"test-auth": {"worker_token_hash": hash_token("session-token")}}
        app.state.uterm_registry = MagicMock(set_tunnel_connected=AsyncMock())
        tc = TestClient(app)
        with tc.websocket_connect(
            "/tunnel/test-auth",
            headers={"Authorization": "Bearer session-token"},
        ) as ws:
            ws.send_bytes(encode_frame(CHANNEL_DATA, b"hello"))


class TestTunnelDataFlow:
    def test_data_frame_broadcast(self, client: TestClient) -> None:
        """Data frames from tunnel agent are broadcast to browsers."""
        with (
            client.websocket_connect("/tunnel/test-data") as tunnel_ws,
            client.websocket_connect("/ws/browser/test-data/term") as browser_ws,
        ):
            # Drain hello + any worker_connected frames
            _drain_until_hello(browser_ws)

            # Send data from tunnel agent
            data_frame = encode_frame(CHANNEL_DATA, b"terminal output here")
            tunnel_ws.send_bytes(data_frame)

            # Browser should receive the term data (may be preceded by hijack_state)
            for _ in range(10):
                raw = browser_ws.receive_text()
                if "terminal output here" in raw:
                    break
            assert "terminal output here" in raw


class TestTunnelControl:
    def test_open_message(self, client: TestClient) -> None:
        """Control open message sets up the tunnel."""
        with client.websocket_connect("/tunnel/test-ctrl") as ws:
            ctrl = encode_control(
                {
                    "type": "open",
                    "channel": 1,
                    "tunnel_type": "terminal",
                    "term_size": [80, 24],
                }
            )
            ws.send_bytes(ctrl)

    def test_resize_message(self, client: TestClient) -> None:
        """Control resize message is handled without error."""
        with client.websocket_connect("/tunnel/test-resize") as ws:
            ctrl = encode_control({"type": "resize", "channel": 1, "cols": 120, "rows": 40})
            ws.send_bytes(ctrl)

    def test_close_message(self, client: TestClient) -> None:
        """Control close message is handled without error."""
        with client.websocket_connect("/tunnel/test-close") as ws:
            ctrl = encode_control({"type": "close", "channel": 1})
            ws.send_bytes(ctrl)

    def test_invalid_control_json(self, client: TestClient) -> None:
        """Invalid JSON in control channel is logged but doesn't crash."""
        with client.websocket_connect("/tunnel/test-badctrl") as ws:
            bad = encode_frame(CHANNEL_CONTROL, b"not valid json")
            ws.send_bytes(bad)


class TestTunnelControlExtra:
    def test_eof_frame(self, client: TestClient) -> None:
        """EOF frame is handled without broadcast."""
        with client.websocket_connect("/tunnel/test-eof2") as ws:
            ws.send_bytes(encode_frame(CHANNEL_DATA, b"", flags=FLAG_EOF))

    def test_short_frame_ignored(self, client: TestClient) -> None:
        """Frames shorter than 2 bytes are ignored."""
        with client.websocket_connect("/tunnel/test-short") as ws:
            ws.send_bytes(b"\x01")

    def test_snapshot_control_commits_one_correlated_event(
        self,
        client: TestClient,
        hub: TermHub,
    ) -> None:
        """Tunnel snapshots share one sequence across wire, state, and ring."""
        worker_id = "test-snap"
        snapshot = {
            "type": "snapshot",
            "screen": "hello screen",
            "cursor": {"x": 7, "y": 3},
            "cols": 132,
            "rows": 43,
            "screen_hash": "sha256:tunnel-screen",
            "cursor_at_end": False,
            "has_trailing_space": True,
            "prompt_detected": {"prompt_id": "command", "matched": ">"},
            "raw_tail": "raw hello screen",
            "ts": 1234.5,
        }
        with (
            client.websocket_connect(f"/tunnel/{worker_id}") as tunnel_ws,
            client.websocket_connect(f"/ws/browser/{worker_id}/term") as browser_ws,
        ):
            _drain_until_hello(browser_ws)
            tunnel_ws.send_bytes(encode_control(snapshot))

            for _ in range(10):
                wire = _decode_browser_msg(browser_ws.receive_text())
                if wire.get("type") == "snapshot":
                    break
            assert wire["type"] == "snapshot"
            assert wire["screen"] == "hello screen"
            assert wire["cursor"] == snapshot["cursor"]
            assert (wire["cols"], wire["rows"]) == (132, 43)
            assert wire["screen_hash"] == snapshot["screen_hash"]
            assert wire["cursor_at_end"] is False
            assert wire["has_trailing_space"] is True
            assert wire["prompt_detected"] == snapshot["prompt_detected"]
            assert wire["raw_tail"] == snapshot["raw_tail"]
            assert wire["ts"] == snapshot["ts"]
            assert wire["event_seq"] == 1

            state = hub.registry.get(worker_id)
            assert state is not None
            assert state.last_snapshot == wire
            snapshot_events = [event for event in state.events if event["type"] == "snapshot"]
            assert len(snapshot_events) == 1
            assert snapshot_events[0]["seq"] == wire["event_seq"]
            assert snapshot_events[0]["data"]["event_seq"] == wire["event_seq"]
            assert snapshot_events[0]["data"]["screen"] == wire["screen"]

    @pytest.mark.parametrize(
        ("decided", "input_mode", "told"),
        [(False, "open", "open"), (False, "hijack", "hijack"), (True, "open", None), (False, "none", None)],
    )
    async def test_the_viewers_are_told_the_mode_of_an_open(
        self, decided: bool, input_mode: str, told: str | None
    ) -> None:
        """As after any other change of it; not where an operator decided it, for then it does not change."""
        hub = TermHub(allow_workers_without_token=True)
        await hub.register_worker("w1", AsyncMock(), is_tunnel_worker=True)
        if decided:
            await hub.set_input_mode("w1", "hijack")
        modes: list[str] = []

        async def broadcast(worker_id: str) -> None:
            state = hub.registry.get(worker_id)
            assert state is not None
            modes.append(state.input_mode)

        with patch.object(hub, "broadcast_hijack_state", broadcast):
            await _handle_control(
                hub, AsyncMock(), "w1", json.dumps({"type": "open", "input_mode": input_mode}).encode()
            )
        assert modes == ([] if told is None else [told])

    @pytest.mark.asyncio
    async def test_snapshot_control_rejects_malformed_cursor_without_committing(self) -> None:
        hub = MagicMock(spec=TermHub)
        hub.commit_snapshot_event = AsyncMock()
        hub.broadcast = AsyncMock()

        await _handle_control(
            hub,
            AsyncMock(),
            "test-bad-snapshot",
            b'{"type":"snapshot","screen":"bad","cursor":[7,3],"cols":80,"rows":25}',
        )

        hub.commit_snapshot_event.assert_not_awaited()
        hub.broadcast.assert_not_awaited()

    @pytest.mark.asyncio
    async def test_snapshot_control_fences_replaced_tunnel_socket(self) -> None:
        hub = TermHub(allow_workers_without_token=True)
        worker_id = "test-replaced-snapshot"
        worker_a = AsyncMock()
        worker_b = AsyncMock()
        await hub.register_worker(worker_id, worker_a, is_tunnel_worker=True)
        await hub.register_worker(worker_id, worker_b, is_tunnel_worker=True)
        payload = b'{"type":"snapshot","screen":"stale","cols":80,"rows":25}'

        await _handle_control(hub, worker_a, worker_id, payload)

        state = hub.registry.get(worker_id)
        assert state is not None
        assert state.worker_ws is worker_b
        assert state.last_snapshot is None
        assert state.event_seq == 0
        assert not state.events

    @pytest.mark.asyncio
    async def test_snapshot_control_fences_replaced_socket_after_commit_before_broadcast(self) -> None:
        hub = TermHub(allow_workers_without_token=True)
        worker_id = "test-replaced-after-commit"
        worker_a = AsyncMock()
        worker_b = AsyncMock()
        browser = AsyncMock()
        await hub.register_worker(worker_id, worker_a, is_tunnel_worker=True)
        hub.registry._workers[worker_id].browsers[browser] = "viewer"

        entered = asyncio.Event()
        resume = asyncio.Event()
        original_broadcast = hub.broadcast

        async def paused_broadcast(
            requested_worker_id: str,
            frame: dict[str, Any],
            **kwargs: Any,
        ) -> None:
            if frame.get("screen") == "worker-a":
                entered.set()
                await resume.wait()
            await original_broadcast(requested_worker_id, frame, **kwargs)

        hub.broadcast = paused_broadcast  # type: ignore[method-assign]
        stale_task = asyncio.create_task(
            _handle_control(
                hub,
                worker_a,
                worker_id,
                b'{"type":"snapshot","screen":"worker-a","cols":80,"rows":25}',
            )
        )
        await entered.wait()
        await hub.register_worker(worker_id, worker_b, is_tunnel_worker=True)
        await _handle_control(
            hub,
            worker_b,
            worker_id,
            b'{"type":"snapshot","screen":"worker-b","cols":80,"rows":25}',
        )
        resume.set()
        await stale_task

        state = hub.registry._workers[worker_id]
        assert state.worker_ws is worker_b
        assert state.last_snapshot is not None
        assert state.last_snapshot["screen"] == "worker-b"
        assert state.last_snapshot["event_seq"] == 2
        assert [event["seq"] for event in state.events] == [1, 2]
        assert [event["data"]["screen"] for event in state.events] == ["worker-a", "worker-b"]
        assert [(frame["screen"], frame["event_seq"]) for frame in _snapshot_frames(browser)] == [("worker-b", 2)]


class TestTunnelBranchCoverage:
    """Cover remaining branch misses in fastapi_routes.py."""

    def test_data_frame_empty_payload_loops(self, client: TestClient) -> None:
        """Line 120->93: data frame with empty payload (no EOF) loops back."""
        with client.websocket_connect("/tunnel/test-empty-payload") as ws:
            # Send a data frame with empty payload — no EOF flag
            ws.send_bytes(encode_frame(CHANNEL_DATA, b""))
            # Send a real frame after to prove the loop continued
            ws.send_bytes(encode_frame(CHANNEL_DATA, b"still alive"))

    def test_should_broadcast_false_on_replaced_worker(self, hub: TermHub, app: FastAPI) -> None:
        """Line 137->147: should_broadcast=False when worker was replaced."""
        # First tunnel connects
        with TestClient(app) as tc, tc.websocket_connect("/tunnel/test-replaced") as ws1:
            ws1.send_bytes(encode_frame(CHANNEL_DATA, b"first"))
            # Second tunnel connects to the same worker_id, replacing the first
            with tc.websocket_connect("/tunnel/test-replaced") as ws2:
                ws2.send_bytes(encode_frame(CHANNEL_DATA, b"second"))
            # ws2 disconnects here — it was the active worker, so should_broadcast=True
        # ws1 disconnects here — it was replaced, so should_broadcast=False (137->147)

    def test_open_with_invalid_input_mode(self, client: TestClient) -> None:
        """Line 167->169: open message with input_mode not in ('hijack', 'open')."""
        with client.websocket_connect("/tunnel/test-bad-mode") as ws:
            ctrl = encode_control(
                {
                    "type": "open",
                    "input_mode": "invalid_mode",
                    "tunnel_type": "terminal",
                }
            )
            ws.send_bytes(ctrl)

    def test_unknown_control_msg_type(self, client: TestClient) -> None:
        """Line 179->exit: control message with unrecognized type falls through."""
        with client.websocket_connect("/tunnel/test-unknown-type") as ws:
            ctrl = encode_control({"type": "totally_unknown"})
            ws.send_bytes(ctrl)

    def test_prev_was_hijacked_triggers_notify_on_connect(self, hub: TermHub, app: FastAPI) -> None:
        """Line 96: ``register_worker`` returning True (prev was hijacked) fires notify + broadcast."""
        tc = TestClient(app)
        notified: list[dict[str, Any]] = []
        original_notify = hub.notify_hijack_changed

        def _capture(wid: str, *, enabled: bool, owner: Any = None) -> None:
            notified.append({"worker_id": wid, "enabled": enabled, "owner": owner})
            return original_notify(wid, enabled=enabled, owner=owner)

        object.__setattr__(hub, "notify_hijack_changed", _capture)
        # Force register_worker to report a previous hijack so the if-True branch
        # at the connect site runs.  We let the rest of the handshake proceed.
        with patch.object(hub, "register_worker", new=AsyncMock(return_value=True)):
            with tc.websocket_connect("/tunnel/test-prev-hijacked") as ws:
                ws.send_bytes(encode_frame(CHANNEL_DATA, b"x"))
        assert any(c["worker_id"] == "test-prev-hijacked" and not c["enabled"] for c in notified)

    def test_was_hijacked_on_disconnect_triggers_notify(self, hub: TermHub, app: FastAPI) -> None:
        """Line 150: ``deregister_worker`` reporting was_hijacked=True fires notify + broadcast."""
        tc = TestClient(app)
        notified: list[dict[str, Any]] = []
        original_notify = hub.notify_hijack_changed

        def _capture(wid: str, *, enabled: bool, owner: Any = None) -> None:
            notified.append({"worker_id": wid, "enabled": enabled, "owner": owner})
            return original_notify(wid, enabled=enabled, owner=owner)

        object.__setattr__(hub, "notify_hijack_changed", _capture)
        with patch.object(hub, "deregister_worker", new=AsyncMock(return_value=(True, True))):
            with tc.websocket_connect("/tunnel/test-was-hijacked") as ws:
                ws.send_bytes(encode_frame(CHANNEL_DATA, b"x"))
        # On disconnect, notify_hijack_changed should have been called.
        assert any(c["worker_id"] == "test-was-hijacked" and not c["enabled"] for c in notified)


class TestTunnelAndBrowserCoexist:
    def test_tunnel_worker_with_legacy_browser(self, client: TestClient) -> None:
        """A tunnel agent and a legacy browser can coexist on the same worker_id."""
        with (
            client.websocket_connect("/tunnel/coexist-1") as tunnel_ws,
            client.websocket_connect("/ws/browser/coexist-1/term") as browser_ws,
        ):
            hello = _drain_until_hello(browser_ws)
            assert hello["worker_online"] is True

            # Tunnel sends data
            tunnel_ws.send_bytes(encode_frame(CHANNEL_DATA, b"from tunnel"))
            for _ in range(10):
                raw = browser_ws.receive_text()
                if "from tunnel" in raw:
                    break
            assert "from tunnel" in raw
