#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Unit tests for DeckMux presence routing in the CF Durable Object.

Coverage:
- presence_update relayed to other browsers
- presence_leave broadcast on disconnect
- presence messages silently dropped when session not presence-enabled
- hello message includes presence_enabled flag
"""

from __future__ import annotations

import sqlite3
from types import SimpleNamespace

from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.do.session_runtime import SessionRuntime

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, encode_control_frame

# ---------------------------------------------------------------------------
# Helpers (mirrors test_session_runtime_unit.py conventions)
# ---------------------------------------------------------------------------


def _decode_sent(raw: str) -> dict:
    decoder = ControlFrameDecoder()
    events = decoder.feed(raw)
    events.extend(decoder.finish())
    assert len(events) == 1
    event = events[0]
    assert isinstance(event, ControlChunk)
    return event.control


def _make_ctx(worker_id: str = "test-worker"):
    conn = sqlite3.connect(":memory:")
    return SimpleNamespace(
        storage=SimpleNamespace(
            sql=SimpleNamespace(exec=conn.execute),
            setAlarm=lambda ms: None,
        ),
        id=SimpleNamespace(name=worker_id),
        getWebSockets=list,  # returns [] — falls back to in-memory dict
    )


def _make_env(mode: str = "jwt", **extra) -> SimpleNamespace:
    # from_env only accepts jwt mode now; always emit a valid jwt config.
    base = {
        "AUTH_MODE": "jwt",
        "JWT_JWKS_URL": JWKS_URL,
        "WORKER_BEARER_TOKEN": "test-worker-token-padded-to-32xyz",
    }
    base.update(extra)
    return SimpleNamespace(**base)


def _make_runtime(worker_id: str = "test-worker") -> SessionRuntime:
    return SessionRuntime(_make_ctx(worker_id), _make_env())


class _MockWs:
    """Sync-send WebSocket stub."""

    def __init__(self, attachment: object = None) -> None:
        self._attachment = attachment
        self.sent: list[str] = []

    def deserializeAttachment(self) -> object:  # noqa: N802
        return self._attachment

    def serializeAttachment(self, value: object) -> None:  # noqa: N802
        self._attachment = value

    def send(self, data: str) -> None:
        self.sent.append(data)


def _browser_ws(worker_id: str = "test-worker") -> _MockWs:
    return _MockWs(attachment=f"browser:admin:{worker_id}")


def _sent_types(ws: _MockWs) -> list[str]:
    return [_decode_sent(m).get("type") for m in ws.sent]


# ---------------------------------------------------------------------------
# test_hello_includes_presence_flag
# ---------------------------------------------------------------------------


async def test_hello_includes_presence_flag_when_enabled() -> None:
    """join sends presence_enabled=True when meta has presence=True."""
    rt = _make_runtime()
    rt.meta["presence"] = True
    ws = _browser_ws()
    await rt.join(ws, "browser", "admin")
    hellos = [_decode_sent(m) for m in ws.sent if _decode_sent(m).get("type") == "hello"]
    assert hellos, "hello frame not found"
    assert hellos[0].get("presence_enabled") is True


async def test_hello_includes_presence_flag_when_disabled() -> None:
    """join sends presence_enabled=False when meta has no presence key."""
    rt = _make_runtime()
    ws = _browser_ws()
    await rt.join(ws, "browser", "admin")
    hellos = [_decode_sent(m) for m in ws.sent if _decode_sent(m).get("type") == "hello"]
    assert hellos, "hello frame not found"
    assert hellos[0].get("presence_enabled") is False


async def test_hello_includes_presence_sync_when_enabled() -> None:
    """join sends presence_sync after hello when presence is enabled."""
    rt = _make_runtime()
    rt.meta["presence"] = True
    ws = _browser_ws()
    await rt.join(ws, "browser", "admin")
    types = _sent_types(ws)
    assert "presence_sync" in types


async def test_hello_no_presence_sync_when_disabled() -> None:
    """join does NOT send presence_sync when presence is disabled."""
    rt = _make_runtime()
    ws = _browser_ws()
    await rt.join(ws, "browser", "admin")
    types = _sent_types(ws)
    assert "presence_sync" not in types


# ---------------------------------------------------------------------------
# test_presence_update_relayed
# ---------------------------------------------------------------------------


async def test_presence_update_relayed_to_other_browsers() -> None:
    """presence_update from one browser is relayed to all other browsers."""
    rt = _make_runtime()
    rt.meta["presence"] = True

    ws_a = _browser_ws()
    ws_b = _browser_ws()

    # Register both sockets
    await rt.join(ws_a, "browser", "admin")
    await rt.join(ws_b, "browser", "admin")

    # Clear sent frames from connect
    ws_a.sent.clear()
    ws_b.sent.clear()

    # Send presence_update from ws_a
    presence_msg = encode_control_frame({"type": "presence_update", "user_id": "u1", "scroll_line": 5})
    await rt.webSocketMessage(ws_a, presence_msg)

    # ws_b should receive the relay; ws_a should NOT (no echo)
    b_types = _sent_types(ws_b)
    assert "presence_update" in b_types, "presence_update not relayed to ws_b"
    assert "presence_update" not in _sent_types(ws_a), "presence_update echoed to sender"


async def test_queued_input_is_private() -> None:
    """Only the sender is told what has been queued."""
    rt = _make_runtime()
    rt.meta["presence"] = True

    ws_a = _browser_ws()
    ws_b = _browser_ws()
    await rt.join(ws_a, "browser", "admin")
    await rt.join(ws_b, "browser", "admin")
    await rt.webSocketMessage(ws_b, encode_control_frame({"type": "control_request"}))
    ws_a.sent.clear()
    ws_b.sent.clear()

    queued_msg = encode_control_frame({"type": "queued_input", "user_id": "u1", "keys": "ls\n"})
    await rt.webSocketMessage(ws_a, queued_msg)

    b_types = _sent_types(ws_b)
    assert not b_types
    assert _decode_sent(ws_a.sent[-1])["queued_keys"] == "ls↵"


# ---------------------------------------------------------------------------
# test_presence_leave_on_disconnect
# ---------------------------------------------------------------------------


async def test_presence_leave_broadcast_on_browser_close() -> None:
    """webSocketClose broadcasts presence_leave to remaining browsers."""
    rt = _make_runtime()
    rt.meta["presence"] = True

    ws_a = _browser_ws()
    ws_b = _browser_ws()
    await rt.join(ws_a, "browser", "admin")
    await rt.join(ws_b, "browser", "admin")
    ws_a.sent.clear()
    ws_b.sent.clear()

    # ws_a disconnects
    await rt.webSocketClose(ws_a, code=1000, reason="bye")

    # ws_b should receive presence_leave
    b_types = _sent_types(ws_b)
    assert "presence_leave" in b_types


async def test_no_presence_leave_for_worker_close() -> None:
    """webSocketClose for a worker socket does NOT emit presence_leave."""
    rt = _make_runtime()
    rt.meta["presence"] = True

    ws_b = _browser_ws()
    await rt.join(ws_b, "browser", "admin")
    ws_b.sent.clear()

    ws_worker = _MockWs(attachment="worker:admin:test-worker")
    rt.worker_ws = ws_worker

    await rt.webSocketClose(ws_worker, code=1000, reason="done")

    # ws_b should receive worker_disconnected, NOT presence_leave
    b_types = _sent_types(ws_b)
    assert "presence_leave" not in b_types


# ---------------------------------------------------------------------------
# test_presence_disabled_session
# ---------------------------------------------------------------------------


async def test_presence_update_dropped_when_disabled() -> None:
    """presence_update is silently dropped when session has no presence flag."""
    rt = _make_runtime()
    # meta does NOT have presence=True

    ws_a = _browser_ws()
    ws_b = _browser_ws()
    await rt.join(ws_a, "browser", "admin")
    await rt.join(ws_b, "browser", "admin")
    ws_a.sent.clear()
    ws_b.sent.clear()

    presence_msg = encode_control_frame({"type": "presence_update", "user_id": "u1"})
    await rt.webSocketMessage(ws_a, presence_msg)

    assert "presence_update" not in _sent_types(ws_b), "presence_update should be dropped"


async def test_presence_leave_not_sent_when_disabled() -> None:
    """No presence_leave on disconnect when session is not presence-enabled."""
    rt = _make_runtime()
    # meta does NOT have presence=True

    ws_a = _browser_ws()
    ws_b = _browser_ws()
    await rt.join(ws_a, "browser", "admin")
    await rt.join(ws_b, "browser", "admin")
    ws_a.sent.clear()
    ws_b.sent.clear()

    await rt.webSocketClose(ws_a, code=1000, reason="bye")

    assert "presence_leave" not in _sent_types(ws_b)


async def test_control_request_dropped_when_disabled() -> None:
    """control_request is silently dropped when presence is not enabled."""
    rt = _make_runtime()

    ws_a = _browser_ws()
    ws_b = _browser_ws()
    await rt.join(ws_a, "browser", "admin")
    await rt.join(ws_b, "browser", "admin")
    ws_a.sent.clear()
    ws_b.sent.clear()

    ctrl_msg = encode_control_frame({"type": "control_request", "user_id": "u1"})
    await rt.webSocketMessage(ws_a, ctrl_msg)

    assert "control_request" not in _sent_types(ws_b)


# ---------------------------------------------------------------------------
# presence_sync payload
# ---------------------------------------------------------------------------


async def test_presence_sync_includes_already_connected_peers() -> None:
    """Second browser gets presence_sync listing the first browser's ID."""
    rt = _make_runtime()
    rt.meta["presence"] = True

    ws_a = _browser_ws()
    ws_b = _browser_ws()
    await rt.join(ws_a, "browser", "admin")
    ws_b.sent.clear()
    await rt.join(ws_b, "browser", "admin")

    syncs = [_decode_sent(m) for m in ws_b.sent if _decode_sent(m).get("type") == "presence_sync"]
    assert syncs, "ws_b did not receive presence_sync"
    users = syncs[0].get("users", [])
    assert len(users) == 1, f"expected 1 peer in sync, got {users}"
    assert syncs[0]["your_id"] == rt.ws_key(ws_b)
    assert users[0]["user_id"] == rt.ws_key(ws_a)


async def test_presence_sync_config_fields() -> None:
    """presence_sync payload includes config with expected keys."""
    rt = _make_runtime()
    rt.meta["presence"] = True

    ws = _browser_ws()
    await rt.join(ws, "browser", "admin")

    syncs = [_decode_sent(m) for m in ws.sent if _decode_sent(m).get("type") == "presence_sync"]
    assert syncs
    config = syncs[0].get("config", {})
    assert "auto_transfer_idle_s" in config
    assert "keystroke_queue" in config


async def test_overrides_and_idle_handoff(monkeypatch) -> None:
    from cf_session_doubles import Edge, Registry
    from provide.uterm.cloudflare import turns

    now = 1.0
    monkeypatch.setattr(turns, "clock", lambda: now)
    options = {"auto_transfer_idle_s": 13, "keystroke_queue": "replay", "keystroke_replay_confirm": False}
    edge = Edge(registry=Registry({"s1": {"visibility": "public", "presence": True, **options}}))
    first = await edge.browser()
    second = await edge.browser(subject="other")
    await edge.say(first, {"type": "control_request"})
    await edge.say(second, {"type": "queued_input", "keys": "ls\r"})
    assert edge.runtime.turns.settings() == options
    now += 3
    await edge.runtime.turns.tick()
    assert _decode_sent(first.sent[-1])["seconds_remaining"] == 10
    now += 10
    await edge.runtime.turns.tick()
    assert _decode_sent(first.sent[-1])["queued_keys"] == ""
    assert _decode_sent(second.sent[-1])["queued_keys"] == "ls\r"
    assert not edge.wake().turns.owner
    await edge.say(first, {"type": "queued_input", "keys": "discard"})
    assert _decode_sent(first.sent[-1])["type"] == "presence_sync"


async def test_connect_saves_per_session_options() -> None:
    import json
    from unittest.mock import AsyncMock

    from provide.uterm.cloudflare.config import CloudflareConfig, JwtConfig
    from provide.uterm.cloudflare.entry.handlers import _handle_connect

    kv = AsyncMock()
    options = {
        "presence": True,
        "auto_transfer_idle_s": 0,
        "keystroke_queue": "replay",
        "keystroke_replay_confirm": False,
    }

    async def create(body):
        req = SimpleNamespace(method="POST", text=AsyncMock(return_value=json.dumps(body)))
        return await _handle_connect(
            req, SimpleNamespace(SESSION_REGISTRY=kv), CloudflareConfig(jwt=JwtConfig(mode="dev"))
        )

    assert (await create(options)).status == 200
    assert options.items() <= json.loads(kv.put.await_args.args[1]).items()
    for name in options:
        assert (await create({name: None})).status == 422


def test_fresh_login_learns_turn_options_without_prior_registry_read() -> None:
    rt = _make_runtime()
    rt._learn_what_it_is({"visibility": "public", "presence": True, "keystroke_queue": "replay"})
    assert rt.meta["presence"]
    assert rt.turns.settings()["keystroke_queue"] == "replay"


async def test_manual_turn_ignores_viewers_and_owner_queues() -> None:
    from cf_session_doubles import Edge, for_everybody

    edge = Edge(registry=for_everybody(presence=True, auto_transfer_idle_s=0))
    owner = await edge.browser()
    other = await edge.browser(subject="other")
    viewer = await edge.browser(role="viewer", subject="viewer")
    take = {"type": "control_request"}
    await edge.say(viewer, take)
    turns = edge.runtime.turns
    assert not turns.owner
    await edge.say(owner, take)
    await edge.say(owner, {"type": "queued_input", "keys": "ignored"})
    await edge.say(other, {"type": "queued_input", "keys": ""})
    assert not turns.waiting
    await edge.say(other, take)
    await edge.say(other, {"type": "queued_input", "keys": "x\r"})
    assert turns.timer is None
    await edge.say(owner, take)
    await edge.say(other, take)
    assert _decode_sent(other.sent[-1])["queued_keys"] == "x↵"
    assert _decode_sent(owner.sent[-1])["queued_keys"] == ""
    await edge.hang_up(other)
    assert not turns.owner


async def test_timer_rechecks_activity_and_departing_sockets(monkeypatch) -> None:
    from cf_session_doubles import Edge, for_everybody
    from provide.uterm.cloudflare import turns

    now = 1.0
    monkeypatch.setattr(turns, "clock", lambda: now)
    edge = Edge(registry=for_everybody(presence=True, auto_transfer_idle_s=10))
    owner = await edge.browser()
    waiting = await edge.browser(subject="waiting")
    take = {"type": "control_request"}
    await edge.say(owner, take)
    await edge.say(waiting, take)
    turn = edge.runtime.turns
    assert turn.timer is not None
    await turn.timer
    assert _decode_sent(owner.sent[-1])["seconds_remaining"] == 10
    now += 2
    await turn.tick()
    await edge.say(waiting, {"type": "presence_update", "typing": True})
    assert turn.warned
    await edge.say(owner, {"type": "presence_update", "typing": True})
    assert not turn.warned and turn.started == now
    waiting.close(1000, "gone")
    await turn.tick()
    assert not turn.waiting and not turn.timer
    owner.close(1000, "gone")
    await turn.tick()
    assert not turn.owner


async def test_failed_turn_delivery_cancels_the_obsolete_broadcast() -> None:
    from cf_session_doubles import Edge, for_everybody

    edge = Edge(registry=for_everybody(presence=True))
    owner = await edge.browser()
    next_browser = await edge.browser(subject="other")
    next_browser.sent.clear()
    owner.fails = True
    await edge.say(owner, {"type": "control_request"})
    assert not edge.runtime.turns.owner
    assert not next_browser.sent


def test_invalid_worker_queue_mode_is_rejected() -> None:
    import pytest
    from cf_session_doubles import Edge

    with pytest.raises(ValueError, match="DECKMUX_KEYSTROKE_QUEUE"):
        Edge(DECKMUX_KEYSTROKE_QUEUE="broadcast")
