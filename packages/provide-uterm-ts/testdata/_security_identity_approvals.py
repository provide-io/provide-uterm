#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``security_identity``: who is told of a command that waits for an approval."""

from __future__ import annotations

import asyncio
import time
from types import SimpleNamespace
from typing import Any
from unittest import mock

from fastapi import FastAPI, Request
from fastapi.testclient import TestClient

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.hub.ext import PolicyDecision
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.models import HijackSendRequest, HijackSession
from provide.uterm.server.bridge.routes.browser_handlers import _handle_input
from provide.uterm.server.bridge.routes.rest import _hijack_send
from provide.uterm.server.config_schema_session import SessionDefinition

# (decision, action of the policy by then, its reason).
OUTCOMES: list[tuple[str, Any, str | None]] = [
    ("approve", "allow", None),
    ("approve", "deny", "frozen"),
    ("reject", "hold", None),
    ("expire", "hold", None),
]


COMMAND = "login --password=hunter2 now\n"

# Who, the role in the session, and the principal.
WHO: dict[str, tuple[str, Principal]] = {
    "admin": ("admin", Principal("alice", roles=frozenset({"admin"}))),
    "tenant_admin": ("admin", Principal("boss", tenant_id="acme", roles=frozenset({"admin"}))),
    "outsider": ("viewer", Principal("boss", tenant_id="globex", roles=frozenset({"admin"}))),
    "session_admin": ("admin", Principal("guest", roles=frozenset({"admin"}), admin_session_scope="w1")),
    "operator": ("operator", Principal("carol", roles=frozenset({"operator"}))),
    "viewer": ("viewer", Principal("dave", roles=frozenset({"viewer"}))),
}


# The tenant of each session; w3 is of none.
TENANTS = {"w1": "acme", "w2": "acme", "w3": None, "secret": "acme"}


async def _definition(session_id: str) -> SessionDefinition:
    return SessionDefinition(session_id=session_id, connector_type="shell", tenant_id=TENANTS[session_id])


def _enter(ws: Any, who: str) -> None:
    ws.state.uterm_principal = WHO[who][1]
    ws.state.uterm_only_watches = who == "outsider"


def _browser(who: str) -> mock.AsyncMock:
    ws = mock.AsyncMock()
    ws.state = SimpleNamespace()
    _enter(ws, who)
    registry = SimpleNamespace(get_definition=_definition)
    ws.app = SimpleNamespace(state=SimpleNamespace(uterm_authz=AuthorizationService(), uterm_registry=registry))
    return ws


def _approval_frames(ws: mock.AsyncMock, request_id: str) -> list[dict[str, Any]]:
    """What *ws* was sent about approvals."""
    frames = []
    for call in ws.send_text.await_args_list:
        for event in ControlFrameDecoder().feed(call.args[0]):
            if hasattr(event, "control") and event.control["type"].startswith("approval_"):
                assert event.control["request_id"] == request_id
                frame = {**event.control, "request_id": "<id>"}
                frame.pop("expires_at", None)
                frame.pop("ts", None)
                frames.append(frame)
    return frames


async def _outcome_case(decision: str, action: Any, reason: str | None) -> dict[str, Any]:
    gate = mock.Mock(intercept_fanout=mock.AsyncMock(return_value=PolicyDecision(action="hold")))
    hub = TermHub()
    members = ["w1", "w2", "secret"]
    browsers: dict[str, dict[str, mock.AsyncMock]] = {}
    for worker_id in members:
        await hub.register_worker(worker_id, mock.AsyncMock())
        browsers[worker_id] = {who: _browser(who) for who in WHO}
        for who, ws in browsers[worker_id].items():
            await hub.register_browser(worker_id, ws, WHO[who][0])
    hub.fan_out_controller = FanOutController(
        hub,
        fanout_policy_gate=gate,
        is_global_admin=mock.AsyncMock(return_value=True),
        resolve_session=mock.AsyncMock(side_effect=lambda worker_id: worker_id),
        can_read_session=mock.AsyncMock(side_effect=lambda _principal, session: session != "secret"),
    )
    alice = Principal(subject_id="alice", roles=frozenset({"admin"}))
    group = FanOutGroup(group_id="g1", name="g", worker_ids=members, created_by="alice", created_at=0.0)
    await hub.fan_out_controller.create_group(group, principal=alice)
    held = await hub.fan_out_controller.send("g1", "ls\n", principal=alice, quiesce_ms=1, max_response_ms=200)
    assert held.approval_id is not None
    if decision == "expire":
        with mock.patch("provide.uterm.server.bridge.hub.approvals.time.time", return_value=time.time() + 301):
            await hub.approval_store.cleanup_expired()
    else:
        gate.intercept_fanout.return_value = PolicyDecision(action=action, reason=reason)
        verdict = PolicyDecision(action="allow" if decision == "approve" else "deny")
        await hub.resolve_approval("group:g1", held.approval_id, verdict, held.command)
    approvals: dict[str, dict[str, Any]] = {}
    for worker_id in members:
        events = [e for e in await hub.get_recent_events(worker_id, 10) if e["type"] == "approval_resolved"]
        assert all(event["data"].pop("request_id") == held.approval_id for event in events)
        approvals[worker_id] = {
            role: _approval_frames(ws, held.approval_id) for role, ws in browsers[worker_id].items()
        }
        approvals[worker_id]["events"] = [
            {"type": e["type"], "data": {**e["data"], "request_id": "<id>"}} for e in events
        ]
    return {
        "decision": decision,
        "now": {"action": action, "reason": reason},
        "command": "ls\n",
        "unreadable": ["secret"],
        "approvals": approvals,
    }


# (id, worker_id, worker_ids, status)
HELD: list[tuple[str, str, list[str], ApprovalStatus]] = [
    ("own", "w1", [], ApprovalStatus.PENDING),
    ("elsewhere", "w2", [], ApprovalStatus.PENDING),
    ("group", "group:g1", ["w1", "w2"], ApprovalStatus.PENDING),
    ("group-elsewhere", "group:g2", ["w2", "w3"], ApprovalStatus.PENDING),
    ("rejected", "w1", [], ApprovalStatus.REJECTED),
    ("expired", "group:g1", ["w1", "w2"], ApprovalStatus.TIMEOUT),
]


def _later_case(who: str) -> dict[str, Any]:
    async def role_of(ws: Any, _worker_id: str) -> str:
        _enter(ws, who)
        return WHO[who][0]

    hub = TermHub(resolve_browser_role=role_of)
    now = time.time()
    for request_id, worker_id, worker_ids, status in HELD:
        group_id = worker_id.removeprefix("group:") if worker_ids else None
        request = ApprovalRequest(
            request_id,
            worker_id,
            "bob",
            None,
            f"echo {request_id}\n",
            status,
            now,
            now + 60,
            group_id=group_id,
            is_fanout=group_id is not None,
            worker_ids=tuple(worker_ids),
        )
        assert hub.approval_store.add(request)
    app = FastAPI()
    app.state.uterm_authz = AuthorizationService()
    app.state.uterm_registry = SimpleNamespace(get_definition=_definition)
    app.include_router(hub.create_router())
    frames: list[dict[str, Any]] = []
    with TestClient(app) as client, client.websocket_connect("/ws/browser/w1/term") as ws:
        decoder = ControlFrameDecoder()
        # Refused with an error, which comes after all that a connection starts with.
        ws.send_text(encode_control_frame({"type": "hijack_request"}))
        while not frames or frames[-1]["type"] != "error":
            frames += [event.control for event in decoder.feed(ws.receive_text()) if hasattr(event, "control")]
    shown = [frame for frame in frames if frame["type"] == "approval_pending"]
    assert all(frame.pop("expires_at") == now + 60 for frame in shown)
    return {"who": who, "shown": [{k: v for k, v in frame.items() if k != "ts"} for frame in shown]}


async def _typed_case() -> dict[str, Any]:
    gate = mock.Mock(intercept_input=mock.AsyncMock(return_value=PolicyDecision(action="hold", request_id="r1")))
    hub = TermHub(policy_gate=gate)
    await hub.register_worker("w1", mock.AsyncMock())
    browsers = {who: _browser(who) for who in WHO}
    for who, ws in browsers.items():
        await hub.register_browser("w1", ws, WHO[who][0])
    typist = mock.AsyncMock()
    await hub.register_browser("w1", typist, "admin")
    assert await hub.try_acquire_ws_hijack("w1", typist) == (True, None)
    assert await _handle_input(hub, typist, "w1", {"type": "input", "data": COMMAND}) == "held"
    await hub.resolve_approval("w1", "r1", PolicyDecision(action="deny", reason="not now"), COMMAND)
    rows = []
    for who, ws in browsers.items():
        events = [event for call in ws.send_text.await_args_list for event in ControlFrameDecoder().feed(call.args[0])]
        shown = [frame["command"] for frame in _approval_frames(ws, "r1") if frame["type"] == "approval_pending"]
        rows.append({"who": who, "shown": shown, "terminal": "".join(e.data for e in events if hasattr(e, "data"))})
    return {"command": COMMAND, "reason": "not now", "cases": rows}


# The cut at 120 characters goes through the secret of the second.
TYPED = [
    "ls\r",
    "x" * 95 + " password=" + "hunter2" * 6 + " prod\r",
    "mysql -u root --password=hunter2\r",
    "y" * 130 + "\r",
]


async def _event_case(keys: str) -> dict[str, Any]:
    hub = TermHub()
    await hub.register_worker("w1", mock.AsyncMock())
    ws = mock.AsyncMock()
    await hub.register_browser("w1", ws, "admin")
    assert await hub.try_acquire_ws_hijack("w1", ws) == (True, None)
    assert await _handle_input(hub, ws, "w1", {"type": "input", "data": keys}) == "sent"
    state = hub.registry.get("w1")
    assert state is not None
    state.hijack_owner = None
    state.hijack_session = HijackSession("h1", "alice", time.monotonic() + 60)
    request = Request({"type": "http", "headers": [], "state": {"uterm_principal": WHO["admin"][1]}})
    assert (await _hijack_send(hub, request, "w1", "h1", HijackSendRequest(keys=keys)))["ok"]
    events = await hub.get_recent_events("w1", 10)
    return {
        "keys": keys,
        **{e["type"]: e["data"]["keys"] for e in events if e["type"] in {"input_send", "hijack_send"}},
    }


def event_cases() -> list[dict[str, Any]]:
    return [asyncio.run(_event_case(keys)) for keys in TYPED]


def outcome_cases() -> list[dict[str, Any]]:
    return [asyncio.run(_outcome_case(*case)) for case in OUTCOMES]


def shown_cases() -> dict[str, Any]:
    return {
        "tenants": TENANTS,
        "held": [
            {"id": name, "worker_id": worker_id, "worker_ids": members, "status": status.value}
            for name, worker_id, members, status in HELD
        ],
        "later": [_later_case(who) for who in WHO],
        "typed": asyncio.run(_typed_case()),
    }
