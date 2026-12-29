#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``POST /worker/{id}/hijack/{hid}/send`` asks the input policy.

It used to deliver whatever the lease holder sent, so whoever may take a session
over could type what the policy forbids everybody who types in a browser.
"""

from __future__ import annotations

import json
import time
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, Mock

import pytest
from fastapi import Request
from fastapi.responses import JSONResponse

from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server.bridge.hub import PolicyContext, PolicyDecision, TermHub
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.models import HijackSendRequest, HijackSession
from provide.uterm.server.bridge.routes import rest_input
from provide.uterm.server.bridge.routes.rest import _hijack_send

WID = "w1"
HID = "h1"
NOT_THE_HOLDER = (404, {"error": "Invalid or expired hijack session."})


class _Gate:
    """Denies what mentions ``rm``, holds what mentions ``sudo``."""

    def __init__(self, request_id: str | None = "r1") -> None:
        self.request_id = request_id
        self.asked: list[str] = []
        self.contexts: list[PolicyContext] = []

    async def intercept_input(self, data: str, context: PolicyContext) -> PolicyDecision:
        self.asked.append(data)
        self.contexts.append(context)
        if "rm" in data:
            return PolicyDecision(action="deny", reason="no")
        if "sudo" in data:
            return PolicyDecision(action="hold", request_id=self.request_id, timeout_s=60)
        return PolicyDecision(action="allow")


class _Holder:
    """A REST lease on a worker, and what reaches that worker."""

    def __init__(self, gate: Any) -> None:
        self.gate = gate
        self.hub = TermHub(policy_gate=gate)
        self.worker = AsyncMock()
        self.browser = AsyncMock()

    async def start(self) -> _Holder:
        await self.hub.register_worker(WID, self.worker)
        await self.hub.register_browser(WID, self.browser, "viewer")
        self.take_lease(HID)
        self.worker.send_text.reset_mock()
        self.browser.send_text.reset_mock()
        return self

    def take_lease(self, hijack_id: str) -> HijackSession:
        lease = HijackSession(hijack_id=hijack_id, owner="bot", lease_expires_at=time.monotonic() + 60)
        self.state.hijack_session = lease
        return lease

    @property
    def state(self) -> Any:
        return self.hub.registry.get(WID)

    async def send(self, keys: str, hijack_id: str = HID) -> tuple[int, Any]:
        principal = SimpleNamespace(
            subject_id="alice", tenant_id="acme", roles=frozenset({"operator"}), claims={"operator": True}
        )
        request = Request({"type": "http", "headers": [], "state": {"uterm_principal": principal}})
        answer = await _hijack_send(self.hub, request, WID, hijack_id, HijackSendRequest(keys=keys))
        if isinstance(answer, JSONResponse):
            return answer.status_code, json.loads(bytes(answer.body))
        return 200, answer["sent"]

    async def resolve(self, action: Any, request_id: str = "r1") -> tuple[bool, str | None]:
        return await self.hub.resolve_approval(WID, request_id, PolicyDecision(action=action), "ignored")

    @property
    def typed(self) -> str:
        received = [e for c in self.worker.send_text.await_args_list for e in ControlFrameDecoder().feed(c.args[0])]
        return "".join(e.data for e in received if hasattr(e, "data"))

    def shown(self) -> list[dict[str, Any]]:
        frames = []
        for call in self.browser.send_text.await_args_list:
            frames += [e.control for e in ControlFrameDecoder().feed(call.args[0]) if hasattr(e, "control")]
        return [f for f in frames if f["type"].startswith("approval_")]


async def test_without_a_policy_keys_are_typed_as_they_come() -> None:
    holder = await _Holder(None).start()
    assert await holder.send("rm") == (200, "rm")
    assert holder.typed == "rm"


async def test_what_the_policy_allows_is_typed() -> None:
    holder = await _Holder(_Gate()).start()
    assert await holder.send("ls\r") == (200, "ls\r")
    assert holder.typed == "ls\r"
    context = holder.gate.contexts[0]
    assert (context.worker_id, context.client_id, context.role, context.action) == (WID, "alice", "operator", "input")
    assert [e["data"]["keys"] for e in await holder.hub.get_recent_events(WID, 10) if e["type"] == "hijack_send"] == [
        "ls\r"
    ]


@pytest.mark.parametrize(
    ("keys", "part"),
    [("rm -rf /\n", "rm -rf /\n"), ("rm", "rm"), ("ls; rm x\n", "rm x"), (" rm x \n", " rm x \n")],
)
async def test_what_the_policy_forbids_is_refused(keys: str, part: str) -> None:
    holder = await _Holder(_Gate()).start()
    assert await holder.send(keys) == (403, {"error": f"Command part blocked by policy: {part}"})
    assert holder.typed == ""
    assert await holder.send("ls\n") == (200, "ls\n")


async def test_a_command_in_pieces_is_judged_whole() -> None:
    holder = await _Holder(_Gate()).start()
    assert await holder.send("r") == (202, {"ok": False, "status": "buffered"})
    assert await holder.send("m") == (202, {"ok": False, "status": "buffered"})
    assert holder.typed == ""
    assert (await holder.send(" x\n"))[0] == 403
    assert holder.gate.asked == ["r", "rm x\n"]
    assert await holder.send("l") == (202, {"ok": False, "status": "buffered"})
    assert await holder.send("s\r") == (200, "ls\r")
    assert holder.typed == "ls\r"


async def test_a_line_may_be_as_long_as_the_buffer_and_no_longer() -> None:
    holder = await _Holder(_Gate()).start()
    holder.hub.max_buffer_chars = 4
    assert (await holder.send("abc"))[0] == 202
    assert await holder.send("\n") == (200, "abc\n")
    assert (await holder.send("abcd"))[0] == 202
    assert await holder.send("\n") == (400, {"error": "Input too long."})
    assert await holder.send("x\n") == (200, "x\n")


async def test_what_needs_approval_waits_for_it(monkeypatch: pytest.MonkeyPatch) -> None:
    holder = await _Holder(_Gate()).start()
    now = time.time()
    monkeypatch.setattr(rest_input, "time", SimpleNamespace(time=lambda: now, monotonic=time.monotonic))
    held = {"ok": False, "status": "approval_required", "request_id": "r1", "expires_at": now + 60}
    assert await holder.send("ls; sudo id\n") == (202, held)
    assert holder.typed == ""
    assert holder.hub.approval_store.get("r1") == ApprovalRequest(
        id="r1",
        worker_id=WID,
        submitter_id="alice",
        submitter_tenant_id="acme",
        command="ls; sudo id\n",
        status=ApprovalStatus.PENDING,
        created_at=now,
        expires_at=now + 60,
        rest_hijack_id=HID,
        revision=1,
    )
    assert holder.shown() == [
        {"type": "approval_pending", "command": "ls; sudo id\n", "request_id": "r1", "expires_at": now + 60}
    ]
    assert await holder.send("ls\n") == (409, {"error": "Earlier input is waiting for approval."})
    assert holder.gate.asked == ["ls", "sudo id"]

    assert await holder.resolve("allow") == (True, None)
    assert "ls; sudo id\n" in holder.typed
    assert (await holder.send("ls\n"))[0] == 200


async def test_an_unfinished_line_can_be_held_too() -> None:
    holder = await _Holder(_Gate()).start()
    assert (await holder.send("sudo"))[0] == 202
    assert holder.hub.approval_store.get("r1").command == "sudo"  # type: ignore[union-attr]
    assert await holder.resolve("allow") == (True, None)
    assert holder.typed.endswith("sudo")


async def test_a_policy_without_an_id_gets_a_fresh_one() -> None:
    holder = await _Holder(_Gate(request_id=None)).start()
    first = (await holder.send("sudo a\n"))[1]["request_id"]
    await holder.resolve("deny", first)
    second = (await holder.send("sudo b\n"))[1]["request_id"]
    assert len({first, second}) == 2
    assert len(first) == 36


async def test_an_id_in_use_is_refused() -> None:
    holder = await _Holder(_Gate()).start()
    await holder.send("sudo a\n")
    await holder.resolve("deny")
    assert await holder.send("sudo b\n") == (409, {"error": "Approval request ID collision."})
    assert (await holder.send("ls\n"))[0] == 200


async def test_a_rejected_command_is_not_typed() -> None:
    holder = await _Holder(_Gate()).start()
    await holder.send("sudo id\n")
    await holder.resolve("deny")
    assert holder.typed == ""
    assert (await holder.send("ls\n"))[0] == 200


async def test_an_expired_request_lets_the_holder_type_again(monkeypatch: pytest.MonkeyPatch) -> None:
    holder = await _Holder(_Gate()).start()
    monkeypatch.setattr(rest_input, "time", SimpleNamespace(time=lambda: 1.0, monotonic=time.monotonic))
    await holder.send("sudo id\n")
    await holder.hub.approval_store.cleanup_expired()
    assert (await holder.send("ls\n"))[0] == 200


async def test_an_approved_command_is_for_the_lease_that_asked() -> None:
    holder = await _Holder(_Gate()).start()
    await holder.send("sudo id\n")
    lease = holder.take_lease("h2")
    lease.awaiting_approval = "r2"
    assert await holder.resolve("allow") == (False, "invalid_owner")
    assert holder.typed == ""
    assert lease.awaiting_approval == "r2"


async def test_an_approval_for_a_worker_that_is_gone_is_refused() -> None:
    holder = await _Holder(_Gate()).start()
    await holder.send("sudo id\n")
    holder.hub.registry._workers.pop(WID)
    assert await holder.resolve("allow") == (False, "invalid_owner")


async def test_a_decision_leaves_a_waiting_browser_alone() -> None:
    """A browser's own approval is still pending, and what it typed is kept."""
    holder = await _Holder(_Gate()).start()
    holder.hub._paused_browsers.add(holder.browser)
    holder.hub._hold_buffers[holder.browser] = "typed meanwhile"
    await holder.send("sudo id\n")
    await holder.resolve("deny")
    assert holder.browser in holder.hub._paused_browsers
    assert holder.hub._hold_buffers == {holder.browser: "typed meanwhile"}


class _LosesTheLease(_Gate):
    """Something happens to the lease while the policy thinks."""

    def __init__(self, change: Any) -> None:
        super().__init__()
        self.change = change
        self.holder: _Holder | None = None

    async def intercept_input(self, data: str, context: PolicyContext) -> PolicyDecision:
        assert self.holder is not None
        self.change(self.holder)
        return await super().intercept_input(data, context)


def _released(holder: _Holder) -> None:
    holder.state.hijack_session = None


def _expired(holder: _Holder) -> None:
    holder.state.hijack_session.lease_expires_at = time.monotonic() - 1


def _retaken(holder: _Holder) -> None:
    holder.take_lease("h2")


def _worker_gone(holder: _Holder) -> None:
    holder.hub.registry._workers.pop(WID, None)


@pytest.mark.parametrize("change", [_released, _expired, _retaken, _worker_gone])
@pytest.mark.parametrize("keys", ["ls", "ls\n", "sudo", "sudo\n"])
async def test_a_lease_lost_while_the_policy_thinks_types_nothing(change: Any, keys: str) -> None:
    gate = _LosesTheLease(change)
    gate.holder = holder = await _Holder(gate).start()
    assert await holder.send(keys) == NOT_THE_HOLDER
    assert holder.typed == ""
    assert holder.hub.approval_store.pending() == []


async def test_a_lease_that_is_gone_is_not_judged() -> None:
    holder = await _Holder(_Gate()).start()
    holder.hub.get_rest_session = AsyncMock(return_value=holder.state.hijack_session)  # type: ignore[method-assign]
    _released(holder)
    assert await holder.send("ls\n") == NOT_THE_HOLDER
    assert holder.gate.asked == []


async def test_a_refusal_is_logged_without_the_keys(monkeypatch: pytest.MonkeyPatch) -> None:
    logger = Mock()
    monkeypatch.setattr(rest_input, "logger", logger)
    holder = await _Holder(_Gate()).start()
    await holder.send("rm x\n")
    logger.debug.assert_called_once_with("rest_input_blocked_by_policy worker_id=%s action=%s", WID, "deny")


async def test_a_lease_ends_at_the_instant_it_expires(monkeypatch: pytest.MonkeyPatch) -> None:
    holder = await _Holder(_Gate()).start()
    expires = holder.state.hijack_session.lease_expires_at
    monkeypatch.setattr(rest_input, "time", SimpleNamespace(time=time.time, monotonic=lambda: expires))
    assert await holder.send("ls\n") == NOT_THE_HOLDER
