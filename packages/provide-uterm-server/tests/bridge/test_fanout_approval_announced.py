#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who is told that a fan-out waits for an approval, and what became of it."""

from __future__ import annotations

import time
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

import pytest
from fastapi import FastAPI
from starlette.testclient import TestClient

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.approval_announcements import announce_hold, show_pending_approvals
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.hub.ext import PolicyDecision
from provide.uterm.server.bridge.identity import Principal

ALICE = Principal(subject_id="alice", roles=frozenset({"admin"}))
MEMBERS = ["w1", "w2"]


#: Of a command as it is typed, and as somebody who cannot decide may read it.
COMMAND, REDACTED = "login --password=hunter2secret\n", "login --[PASSWORD_REDACTED]\n"

# The role of a browser in its session, and its principal. A share link makes
# somebody an admin of that session alone.
WHO: dict[str, tuple[str, Principal | None]] = {
    "admin": ("admin", Principal("bob", roles=frozenset({"admin"}))),
    "shared": ("admin", Principal("guest", roles=frozenset({"admin"}), admin_session_scope="w1")),
    "operator": ("operator", Principal("carol", roles=frozenset({"operator"}))),
    "nobody": ("admin", None),
}
OTHERS = [who for who in WHO if who != "admin"]
#: No session is described: they are for an admin of the whole server. Whose
#: they are otherwise is in ``tests/server/test_tenant_sessions.py``.
NO_SESSIONS = SimpleNamespace(get_definition=AsyncMock(return_value=None))


def _browser(who: str) -> AsyncMock:
    ws = AsyncMock()
    ws.state = SimpleNamespace(uterm_principal=WHO[who][1])
    ws.app = SimpleNamespace(state=SimpleNamespace(uterm_authz=AuthorizationService(), uterm_registry=NO_SESSIONS))
    return ws


def _approval_frames(ws: AsyncMock) -> list[dict[str, Any]]:
    events = [event for call in ws.send_text.await_args_list for event in ControlFrameDecoder().feed(call.args[0])]
    frames = [event.control for event in events if hasattr(event, "control")]
    return [frame for frame in frames if frame["type"].startswith("approval_")]


class _Held:
    """A fan-out of alice to w1 and w2 that waits, and an unrelated session w3."""

    def __init__(self) -> None:
        self.hub = TermHub()
        self.gate = AsyncMock()
        self.gate.intercept_fanout.return_value = PolicyDecision(action="hold")
        self.browsers: dict[tuple[str, str], AsyncMock] = {}
        self.id = ""

    async def start(self) -> _Held:
        for worker_id in [*MEMBERS, "w3"]:
            await self.hub.register_worker(worker_id, AsyncMock())
            for who, (role, _) in WHO.items():
                self.browsers[worker_id, who] = _browser(who)
                await self.hub.register_browser(worker_id, self.browsers[worker_id, who], role)
        controller = FanOutController(
            self.hub,
            fanout_policy_gate=self.gate,
            is_global_admin=AsyncMock(return_value=True),
            resolve_session=AsyncMock(return_value=object()),
            can_read_session=AsyncMock(return_value=True),
        )
        self.hub.fan_out_controller = controller
        group = FanOutGroup(group_id="g1", name="g", worker_ids=MEMBERS, created_by="/alice", created_at=0.0)
        await controller.create_group(group, principal=ALICE)
        held = await controller.send("g1", COMMAND, principal=ALICE, quiesce_ms=1, max_response_ms=50)
        assert held.approval_id is not None
        self.id = held.approval_id
        return self

    def frames(self, worker_id: str, who: str) -> list[dict[str, Any]]:
        return _approval_frames(self.browsers[worker_id, who])

    async def outcomes(self, worker_id: str) -> list[dict[str, Any]]:
        events = await self.hub.get_recent_events(worker_id, 50)
        return [event["data"] for event in events if event["type"] == "approval_resolved"]

    async def told(self, outcome: str, detail: str | None) -> None:
        """Each member's events have the outcome, and the admin in it saw both."""
        for worker_id in MEMBERS:
            assert await self.outcomes(worker_id) == [{"request_id": self.id, "outcome": outcome, "detail": detail}]
            pending, resolved = self.frames(worker_id, "admin")
            assert (pending["type"], pending["command"], pending["request_id"]) == (
                "approval_pending",
                COMMAND,
                self.id,
            )
            assert (resolved["outcome"], resolved["request_id"]) == (outcome, self.id)
            assert resolved["detail"] == detail
            assert [self.frames(worker_id, who) for who in OTHERS] == [[], [], []]
        assert await self.outcomes("w3") == []
        assert self.frames("w3", "admin") == []


async def test_a_release_is_announced() -> None:
    held = await _Held().start()
    await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="allow"), COMMAND)
    await held.told("approved", None)


async def test_a_release_that_types_nowhere_is_announced() -> None:
    held = await _Held().start()
    held.gate.intercept_fanout.return_value = PolicyDecision(action="deny", reason="frozen")
    result = await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="allow"), COMMAND)
    assert result == (False, "fanout_error:frozen")
    await held.told("refused", "fanout_error:frozen")


async def test_a_rejection_is_announced() -> None:
    held = await _Held().start()
    await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="deny"), COMMAND)
    await held.told("rejected", None)


async def test_a_timeout_is_announced(monkeypatch: pytest.MonkeyPatch) -> None:
    held = await _Held().start()
    later = time.time() + 301
    monkeypatch.setattr("provide.uterm.server.bridge.hub.approvals.time.time", lambda: later)
    await held.hub.approval_store.cleanup_expired()
    await held.told("timeout", "expired")


async def test_a_browser_that_went_away_keeps_nobody_from_being_told() -> None:
    held = await _Held().start()
    gone = held.browsers["w1", "admin"]
    gone.send_text.side_effect = RuntimeError("closed")
    await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="deny"), COMMAND)
    assert gone not in (await held.hub._get("w1")).browsers
    assert [frame["outcome"] for frame in held.frames("w2", "admin")[1:]] == ["rejected"]
    assert len(await held.outcomes("w1")) == 1


async def test_the_other_sessions_are_named_only_to_the_one_who_decided() -> None:
    held = await _Held().start()
    controller = held.hub.fan_out_controller
    assert controller is not None
    controller._can_read_session = AsyncMock(side_effect=[True, False])
    result = await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="allow"), COMMAND)
    assert result == (True, "fanout_partial_failure:w2")
    await held.told("approved", "fanout_partial_failure")


def _waiting(request_id: str, worker_id: str, **fields: Any) -> ApprovalRequest:
    now = time.time()
    return ApprovalRequest(
        request_id, worker_id, "bob", None, f"{request_id}\n", ApprovalStatus.PENDING, now, now + 60, **fields
    )


@pytest.mark.parametrize("who", list(WHO))
def test_an_admin_who_connects_later_is_shown_what_waits(who: str) -> None:
    shown = ["own", "group"] if who == "admin" else []

    async def role_of(ws: Any, _worker_id: str) -> str:
        role, ws.state.uterm_principal = WHO[who]
        return role

    hub = TermHub(resolve_browser_role=role_of)
    for request in (
        _waiting("own", "w1"),
        _waiting("elsewhere", "w2"),
        _waiting("group", "group:g1", group_id="g1", is_fanout=True, worker_ids=("w1", "w2")),
        _waiting("done", "w1"),
    ):
        assert hub.approval_store.add(request)
    done = hub.approval_store.get("done")
    assert done is not None
    assert hub.approval_store.claim("done", ApprovalStatus.REJECTED, expected_revision=done.revision)
    app = FastAPI()
    app.state.uterm_authz = AuthorizationService()
    app.state.uterm_registry = NO_SESSIONS
    app.include_router(hub.create_router())
    with TestClient(app) as client, client.websocket_connect("/ws/browser/w1/term") as ws:
        decoder = ControlFrameDecoder()
        # Refused with an error, which comes after all that a connection starts with.
        ws.send_text(encode_control_frame({"type": "hijack_request"}))
        frames: list[dict[str, Any]] = []
        while not frames or frames[-1]["type"] != "error":
            frames += [event.control for event in decoder.feed(ws.receive_text()) if hasattr(event, "control")]
    pending = [frame for frame in frames if frame["type"] == "approval_pending"]
    assert [frame["request_id"] for frame in pending] == shown
    assert [frame["command"] for frame in pending] == [f"{request_id}\n" for request_id in shown]
    assert all(frame["expires_at"] > time.time() for frame in pending)


async def test_what_was_decided_in_the_meantime_is_not_shown() -> None:
    hub = TermHub()
    for request_id in ("first", "second"):
        assert hub.approval_store.add(_waiting(request_id, "w1"))

    async def decide_the_second(_text: str) -> None:
        hub.approval_store.resolve("second", ApprovalStatus.REJECTED, expected_revision=2)

    ws = _browser("admin")
    ws.send_text.side_effect = decide_the_second
    await show_pending_approvals(hub, "w1", ws, "admin")
    assert ws.send_text.await_count == 1


async def test_an_admin_check_that_fails_shows_nothing() -> None:
    hub = TermHub()
    assert hub.approval_store.add(_waiting("first", "w1"))
    ws = _browser("admin")
    ws.app.state.uterm_authz = AsyncMock()
    ws.app.state.uterm_authz.is_admin.side_effect = RuntimeError("the policy service is down")
    await show_pending_approvals(hub, "w1", ws, "admin")
    ws.send_text.assert_not_awaited()


async def test_only_those_who_can_decide_read_the_secrets_of_a_held_command() -> None:
    held = await _Held().start()
    request = _waiting("typed", "w3")
    request.command = COMMAND
    assert held.hub.approval_store.add(request)
    await announce_hold(held.hub, request)
    seen = {who: held.frames("w3", who)[-1]["command"] for who in WHO}
    assert seen == {"admin": COMMAND, **dict.fromkeys(OTHERS, REDACTED)}

    await held.hub.resolve_approval("w3", "typed", PolicyDecision(action="deny"), COMMAND)
    for who in WHO:
        sent = "".join(str(call.args[0]) for call in held.browsers["w3", who].send_text.await_args_list)
        assert "\r\x1b[31m[REJECTED] Command 'login --[PASSWORD_REDACTED]' blocked by Admin.\x1b[0m\r" in sent


async def test_the_events_of_a_session_have_no_secret_of_a_held_command() -> None:
    held = await _Held().start()
    # The cut comes in the middle of the secret.
    secret = "hunter2" * 6  # pragma: allowlist secret
    command = "echo " + "x" * 475 + f" password={secret} --now\n"
    controller = held.hub.fan_out_controller
    assert controller is not None
    await controller.send("g1", command, principal=ALICE)
    events = [event for event in await held.hub.get_recent_events("w1", 50) if event["type"] == "terminal.fanout.hold"]
    assert events[-1]["data"]["command"] == ("echo " + "x" * 475 + " [PASSWORD_REDACTED] --now\n")[:500]
    assert "hunter" not in str(events[-1])
