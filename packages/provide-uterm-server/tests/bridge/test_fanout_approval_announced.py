#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who is told that a fan-out waits for an approval, and what became of it."""

from __future__ import annotations

import time
from typing import Any
from unittest.mock import AsyncMock

import pytest
from fastapi import FastAPI
from starlette.testclient import TestClient

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.approval_announcements import show_pending_approvals
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.hub.ext import PolicyDecision
from provide.uterm.server.bridge.identity import Principal

ALICE = Principal(subject_id="alice", roles=frozenset({"admin"}))
MEMBERS = ["w1", "w2"]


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
            for role in ("admin", "viewer"):
                self.browsers[worker_id, role] = AsyncMock()
                await self.hub.register_browser(worker_id, self.browsers[worker_id, role], role)
        controller = FanOutController(
            self.hub,
            fanout_policy_gate=self.gate,
            is_global_admin=AsyncMock(return_value=True),
            resolve_session=AsyncMock(return_value=object()),
            can_read_session=AsyncMock(return_value=True),
        )
        self.hub.fan_out_controller = controller
        group = FanOutGroup(group_id="g1", name="g", worker_ids=MEMBERS, created_by="alice", created_at=0.0)
        await controller.create_group(group, principal=ALICE)
        held = await controller.send("g1", "ls\n", principal=ALICE, quiesce_ms=1, max_response_ms=50)
        assert held.approval_id is not None
        self.id = held.approval_id
        return self

    def frames(self, worker_id: str, role: str) -> list[dict[str, Any]]:
        sent = self.browsers[worker_id, role].send_text.await_args_list
        events = [event for call in sent for event in ControlFrameDecoder().feed(call.args[0])]
        frames = [event.control for event in events if hasattr(event, "control")]
        return [frame for frame in frames if frame["type"].startswith("approval_")]

    async def outcomes(self, worker_id: str) -> list[dict[str, Any]]:
        events = await self.hub.get_recent_events(worker_id, 50)
        return [event["data"] for event in events if event["type"] == "approval_resolved"]

    async def told(self, outcome: str, detail: str | None) -> None:
        """Each member's events have the outcome, and the admins in it saw both."""
        for worker_id in MEMBERS:
            assert await self.outcomes(worker_id) == [{"request_id": self.id, "outcome": outcome, "detail": detail}]
            pending, resolved = self.frames(worker_id, "admin")
            assert (pending["type"], pending["command"], pending["request_id"]) == ("approval_pending", "ls\n", self.id)
            assert (resolved["outcome"], resolved["request_id"]) == (outcome, self.id)
            assert resolved["detail"] == detail
            assert self.frames(worker_id, "viewer") == []
        assert await self.outcomes("w3") == []
        assert self.frames("w3", "admin") == []


async def test_a_release_is_announced() -> None:
    held = await _Held().start()
    await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="allow"), "ls\n")
    await held.told("approved", None)


async def test_a_release_that_types_nowhere_is_announced() -> None:
    held = await _Held().start()
    held.gate.intercept_fanout.return_value = PolicyDecision(action="deny", reason="frozen")
    result = await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="allow"), "ls\n")
    assert result == (False, "fanout_error:frozen")
    await held.told("refused", "fanout_error:frozen")


async def test_a_rejection_is_announced() -> None:
    held = await _Held().start()
    await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="deny"), "ls\n")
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
    await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="deny"), "ls\n")
    assert gone not in (await held.hub._get("w1")).browsers
    assert [frame["outcome"] for frame in held.frames("w2", "admin")[1:]] == ["rejected"]
    assert len(await held.outcomes("w1")) == 1


async def test_the_other_sessions_are_named_only_to_the_one_who_decided() -> None:
    held = await _Held().start()
    controller = held.hub.fan_out_controller
    assert controller is not None
    controller._can_read_session = AsyncMock(side_effect=[True, False])
    result = await held.hub.resolve_approval("group:g1", held.id, PolicyDecision(action="allow"), "ls\n")
    assert result == (True, "fanout_partial_failure:w2")
    await held.told("approved", "fanout_partial_failure")


def _waiting(request_id: str, worker_id: str, **fields: Any) -> ApprovalRequest:
    now = time.time()
    return ApprovalRequest(
        request_id, worker_id, "bob", f"{request_id}\n", ApprovalStatus.PENDING, now, now + 60, **fields
    )


@pytest.mark.parametrize(("role", "shown"), [("admin", ["own", "group"]), ("operator", []), ("viewer", [])])
def test_an_admin_who_connects_later_is_shown_what_waits(role: str, shown: list[str]) -> None:
    async def role_of(_ws: Any, _worker_id: str) -> str:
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
    app.include_router(hub.create_router())
    with TestClient(app) as client, client.websocket_connect("/ws/browser/w1/term") as ws:
        decoder = ControlFrameDecoder()
        # Refused with an error, which comes after all that a connection starts with.
        ws.send_text(encode_control_frame({"type": "fanout_send"}))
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

    ws = AsyncMock()
    ws.send_text.side_effect = decide_the_second
    await show_pending_approvals(hub, "w1", ws)
    assert ws.send_text.await_count == 1
