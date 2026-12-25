#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What was typed into a session is in its events without its secrets."""

from __future__ import annotations

import time
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from fastapi import Request

from provide.uterm.server.bridge.hub import PolicyDecision, TermHub
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.models import HijackSendRequest, HijackSession
from provide.uterm.server.bridge.routes.browser_handlers import _handle_input
from provide.uterm.server.bridge.routes.rest import _hijack_send

ALICE = Principal("alice", roles=frozenset({"operator"}))

# The cut at 120 characters goes through the secret.
TYPED = "x" * 95 + " password=" + "hunter2" * 6 + " prod\r"
KEPT = ("x" * 95 + " [PASSWORD_REDACTED] prod\r")[:120]


@pytest.mark.parametrize("gated", [False, True])
async def test_what_a_browser_types(gated: bool) -> None:
    gate = MagicMock(intercept_input=AsyncMock(return_value=PolicyDecision(action="allow")))
    hub = TermHub(policy_gate=gate) if gated else TermHub()
    worker, ws = AsyncMock(), AsyncMock()
    await hub.register_worker("w1", worker)
    await hub.register_browser("w1", ws, "admin")
    assert await hub.try_acquire_ws_hijack("w1", ws) == (True, None)
    assert await _handle_input(hub, ws, "w1", {"type": "input", "data": TYPED}) == "sent"
    assert "hunter2" in worker.send_text.await_args.args[0]
    events = await hub.get_recent_events("w1", 10)
    assert [event["data"]["keys"] for event in events if event["type"] == "input_send"] == [KEPT]


async def test_what_a_rest_lease_types() -> None:
    hub = TermHub()
    await hub.register_worker("w1", AsyncMock())
    state = hub.registry.get("w1")
    assert state is not None
    state.hijack_session = HijackSession("h1", "alice", time.monotonic() + 60)
    request = Request({"type": "http", "headers": [], "state": {"uterm_principal": ALICE}})
    answer: Any = await _hijack_send(hub, request, "w1", "h1", HijackSendRequest(keys=TYPED))
    assert answer["sent"] == TYPED
    events = await hub.get_recent_events("w1", 10)
    assert [event["data"]["keys"] for event in events if event["type"] == "hijack_send"] == [KEPT]
