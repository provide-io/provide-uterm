#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a REST hijack lease lets its holder read, and who may end it from the first moment."""

from __future__ import annotations

import time
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

from fastapi import Request

from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.ext import RedactionRule
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.models import HijackAcquireRequest
from provide.uterm.server.bridge.routes.rest import _hijack_acquire, _hijack_release, _hijack_snapshot
from provide.uterm.server.models import SessionDefinition


class _OperatorPolicy:
    async def get_redaction_rules(self, context: Any) -> list[RedactionRule]:
        return [RedactionRule(pattern="SECRET-[0-9]+", replacement="[hidden]")] if context.role == "operator" else []


def _request(subject: str, role: str) -> Request:
    app = SimpleNamespace(
        state=SimpleNamespace(
            uterm_registry=SimpleNamespace(
                get_definition=AsyncMock(return_value=SessionDefinition(session_id="w1", owner="carol"))
            ),
            uterm_authz=AuthorizationService(),
        )
    )
    principal = Principal(subject_id=subject, roles=frozenset({role}), scopes=frozenset())
    return Request({"type": "http", "client": ("203.0.113.5", 0), "app": app, "state": {"uterm_principal": principal}})


async def _leased_hub(policy: Any) -> TermHub:
    hub = TermHub(output_policy_gate=policy)
    await hub.register_worker("w1", AsyncMock())
    await hub.try_acquire_rest_hijack("w1", owner="x", lease_s=60, hijack_id="h1", now=time.monotonic())
    await hub.commit_snapshot_event(
        "w1",
        {
            "type": "snapshot",
            "screen": "token SECRET-1",
            "raw_tail": "SECRET-1",
            "prompt_detected": {"prompt_id": "login", "matched": "SECRET-1"},
            "ts": time.time(),
        },
    )
    return hub


async def test_a_hijacker_reads_the_screen_its_role_may_see() -> None:
    hub = await _leased_hub(_OperatorPolicy())

    answer = await _hijack_snapshot(hub, _request("alice", "operator"), "w1", "h1", 50)

    assert "SECRET-1" not in str(answer)
    assert answer["snapshot"]["screen"] == "token [hidden]"
    assert answer["prompt_id"] == "login"
    # What the hub holds is untouched: another role still reads all of it.
    stored = await hub.get_last_snapshot("w1")
    assert stored is not None
    assert stored["screen"] == "token SECRET-1"


async def test_a_role_without_rules_reads_the_screen_whole() -> None:
    hub = await _leased_hub(_OperatorPolicy())
    answer = await _hijack_snapshot(hub, _request("root", "admin"), "w1", "h1", 50)
    assert answer["snapshot"]["screen"] == "token SECRET-1"


async def test_without_a_policy_the_screen_is_whole() -> None:
    hub = await _leased_hub(None)
    answer = await _hijack_snapshot(hub, _request("alice", "operator"), "w1", "h1", 50)
    assert answer["snapshot"]["screen"] == "token SECRET-1"


async def test_the_lease_belongs_to_its_acquirer_before_anyone_hears_of_it() -> None:
    """The event and the state broadcast name the lease; both must find it owned."""
    hub = TermHub()
    await hub.register_worker("w1", AsyncMock())
    attempts: list[Any] = []

    async def steal(worker_id: str) -> None:
        state = hub.registry.get(worker_id)
        assert state is not None
        lease = state.hijack_session
        assert lease is not None
        attempts.append(await _hijack_release(hub, _request("mallory", "operator"), worker_id, lease.hijack_id))

    hub.broadcast_hijack_state = steal  # type: ignore[method-assign]
    acquired = await _hijack_acquire(hub, _request("alice", "operator"), "w1", HijackAcquireRequest(owner="alice"))

    assert [getattr(answer, "status_code", 200) for answer in attempts] == [403]
    lease = await hub.get_rest_session("w1", acquired["hijack_id"])
    assert lease is not None
    assert lease.acquired_by == "/alice"
