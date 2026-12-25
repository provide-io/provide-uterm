#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A number that is too large for anything is the caller's mistake, and breaks nothing."""

from __future__ import annotations

import time
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, request, signed_in
from provide.uterm.cloudflare.api._tunnel_api import handle_tunnels

FAR = float("inf")
TOO_LONG = "9" * 40


async def _acquire(edge: Edge, **body: Any) -> tuple[int, Any]:
    return await edge.ask("/worker/s1/hijack/acquire", method="POST", body=body, headers=signed_in())


@pytest.mark.parametrize("lease_s", [FAR, -FAR, float("nan")])
async def test_a_lease_for_ever_is_refused(lease_s: float) -> None:
    edge = Edge()
    await edge.worker()
    refusal = (400, {"error": "lease_s must be an integer"})
    assert await _acquire(edge, lease_s=lease_s) == refusal
    _, lease = await _acquire(edge)
    path = f"/worker/s1/hijack/{lease['hijack_id']}/heartbeat"
    assert await edge.ask(path, method="POST", body={"lease_s": lease_s}, headers=signed_in()) == refusal


async def test_waiting_for_ever_is_waiting_as_long_as_usual() -> None:
    edge = Edge()
    worker = await edge.worker()
    await edge.say(worker, {"type": "snapshot", "screen": "$ ", "ts": time.time()})
    _, lease = await _acquire(edge)
    body = {"keys": "ls", "expect_regex": "[$]", "timeout_ms": FAR, "poll_interval_ms": FAR}
    path = f"/worker/s1/hijack/{lease['hijack_id']}/send"
    assert (await edge.ask(path, method="POST", body=body, headers=signed_in()))[0] == 200


@pytest.mark.parametrize(
    "path",
    [
        f"events?after_seq={TOO_LONG}",
        f"events?after_seq=-{TOO_LONG}",
        f"recording/entries?offset={TOO_LONG}",
        f"events/stream?after_seq={TOO_LONG}",
    ],
)
async def test_so_far_on_there_is_nothing(path: str) -> None:
    answer: Any = await Edge().runtime.fetch(request(f"/api/sessions/s1/{path}", headers=signed_in()))
    assert answer.status == 200


@pytest.mark.parametrize("ttl_s", [FAR, float("nan")])
async def test_a_tunnel_for_ever_is_refused(ttl_s: float) -> None:
    env = SimpleNamespace(SESSION_REGISTRY=Registry())
    asked = request("/api/tunnels", method="POST", body={"ttl_s": ttl_s})
    answer: Any = await handle_tunnels(asked, env, None)
    assert answer.status == 422
