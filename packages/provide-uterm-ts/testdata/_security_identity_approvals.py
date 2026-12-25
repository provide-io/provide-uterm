#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``security_identity``: who is told of a command that waits for an approval."""

from __future__ import annotations

import asyncio
import time
from typing import Any
from unittest import mock

from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.hub.ext import PolicyDecision
from provide.uterm.server.bridge.identity import Principal

# (decision, action of the policy by then, its reason).
OUTCOMES: list[tuple[str, Any, str | None]] = [
    ("approve", "allow", None),
    ("approve", "deny", "frozen"),
    ("reject", "hold", None),
    ("expire", "hold", None),
]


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
        browsers[worker_id] = {role: mock.AsyncMock() for role in ("admin", "viewer")}
        for role, ws in browsers[worker_id].items():
            await hub.register_browser(worker_id, ws, role)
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


def _shown_case(role: str) -> dict[str, Any]:
    async def role_of(_ws: Any, _worker_id: str) -> str:
        return role

    hub = TermHub(resolve_browser_role=role_of)
    now = time.time()
    for request_id, worker_id, worker_ids, status in HELD:
        group_id = worker_id.removeprefix("group:") if worker_ids else None
        request = ApprovalRequest(
            request_id,
            worker_id,
            "bob",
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
    app.include_router(hub.create_router())
    frames: list[dict[str, Any]] = []
    with TestClient(app) as client, client.websocket_connect("/ws/browser/w1/term") as ws:
        decoder = ControlFrameDecoder()
        # Refused with an error, which comes after all that a connection starts with.
        ws.send_text(encode_control_frame({"type": "fanout_send"}))
        while not frames or frames[-1]["type"] != "error":
            frames += [event.control for event in decoder.feed(ws.receive_text()) if hasattr(event, "control")]
    shown = [frame for frame in frames if frame["type"] == "approval_pending"]
    assert all(frame.pop("expires_at") == now + 60 for frame in shown)
    return {"role": role, "shown": [{k: v for k, v in frame.items() if k != "ts"} for frame in shown]}


def outcome_cases() -> list[dict[str, Any]]:
    return [asyncio.run(_outcome_case(*case)) for case in OUTCOMES]


def shown_cases() -> dict[str, Any]:
    return {
        "held": [
            {"id": name, "worker_id": worker_id, "worker_ids": members, "status": status.value}
            for name, worker_id, members, status in HELD
        ],
        "cases": [_shown_case(role) for role in ("admin", "operator", "viewer")],
    }
