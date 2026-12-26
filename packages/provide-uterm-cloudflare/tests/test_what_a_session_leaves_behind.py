#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the registry says of a session whose worker left, and whom it still lets in.

A tunnel's agent comes back, and its links have to work then. Once the session
itself is deleted they end, and so they do when they are revoked.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Registry, Socket, bearer, for_everybody, signed_in
from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_revoke_tokens, handle_tunnel_rotate_tokens
from provide.uterm.cloudflare.auth.jwt import Principal
from provide.uterm.cloudflare.do.session_runtime import runtime as session_runtime

from provide.uterm.tunnel.token_hash import hash_token

AGENT, SHARE, CONTROL = "the-token-of-the-agent", "the-token-of-the-share-link", "the-token-of-the-control-link"
ADMIN = Principal("an-admin", roles=frozenset({"admin"}))


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> list[float]:
    now = [1_000.0]
    monkeypatch.setattr(session_runtime, "monotonic", lambda: now[0])
    return now


def _tunnel() -> Edge:
    entry = {
        "visibility": "private",
        "owner": "somebody",
        "connector_type": "tunnel:terminal",
        "worker_token_hash": hash_token(AGENT),
        "share_token_hash": hash_token(SHARE),
        "control_token_hash": hash_token(CONTROL),
    }
    return Edge("s1", Registry({"s1": entry}))


def _link(token: str) -> dict[str, str]:
    return {"cookie": f"uterm_tunnel_s1={token}"}


async def _agent(edge: Edge) -> Socket:
    return await edge.join("/tunnel/s1", bearer(AGENT))


async def _guest(edge: Edge, token: str = SHARE) -> Socket:
    return await edge.join("/ws/browser/s1/term", _link(token))


async def _answers(edge: Edge) -> list[int]:
    """What the agent and the holders of both links are told who come now."""
    agent, _ = await edge.knock("/tunnel/s1", bearer(AGENT))
    return [agent, *[(await edge.ask("/api/sessions/s1", headers=_link(token)))[0] for token in (SHARE, CONTROL)]]


@pytest.mark.parametrize("how", ["closed", "failed", "closed after a sleep", "disconnected by an operator"])
async def test_a_tunnel_goes_on_when_its_agent_comes_back(how: str) -> None:
    edge = _tunnel()
    before = edge.registry.entry("s1") or {}
    agent, guest = await _agent(edge), await _guest(edge)
    guest.take()
    if how == "failed":
        await edge.runtime.webSocketError(agent, RuntimeError("reset"))
    else:
        if how == "closed after a sleep":
            edge.wake()
        if how == "disconnected by an operator":
            assert (await edge.ask("/api/sessions/s1/disconnect", method="POST", headers=signed_in()))[0] == 200
        await edge.runtime.webSocketClose(agent, 1001, "")
    assert [frame["type"] for frame in guest.take()] == ["worker_disconnected"]

    entry = edge.registry.entry("s1") or {}
    assert (entry["connected"], entry["lifecycle_state"]) == (False, "stopped")
    assert {name: entry[name] for name in before} == before
    edge.wake()
    await _agent(edge)
    assert [frame["type"] for frame in guest.take()] == ["worker_connected"]
    assert [frame["type"] for frame in (await _guest(edge)).take()] == ["hello", "hijack_state"]
    assert (edge.registry.entry("s1") or {})["connected"] is True


async def test_a_tunnel_can_get_new_tokens_when_its_agent_left() -> None:
    edge = _tunnel()
    await edge.runtime.webSocketClose(await _agent(edge), 1000, "")
    answer = await handle_tunnel_rotate_tokens(object(), edge.runtime.env, "s1", ADMIN)
    assert (answer.status, "worker_token" in json.loads(answer.body)) == (200, True)


async def test_a_worker_that_nobody_described_leaves_no_entry() -> None:
    edge = Edge()
    worker = await edge.worker()
    assert edge.registry.entry("s1") is not None
    await edge.runtime.webSocketClose(worker, 1000, "")
    assert edge.registry.data == {}


async def test_an_entry_that_was_deleted_does_not_come_back() -> None:
    edge = Edge(registry=for_everybody())
    worker = await edge.worker()
    edge.registry.data.clear()
    await edge.runtime.webSocketClose(worker, 1000, "")
    assert edge.registry.data == {}


async def test_a_session_that_is_deleted_ends_for_everybody(clock: list[float]) -> None:
    edge = _tunnel()
    sockets = [await _agent(edge), await _guest(edge), await _guest(edge, CONTROL), await edge.raw()]
    edge.wake()
    assert (await edge.ask("/api/sessions/s1", method="DELETE", headers=signed_in()))[0] == 200
    assert [socket.closed for socket in sockets] == [(1001, "session deleted")] * 4
    # The Worker takes the entry away then, and the agent's leaving does not write it.
    edge.registry.data.clear()
    await edge.runtime.webSocketClose(sockets[0], 1001, "")
    assert edge.registry.data == {}
    edge.wake()
    assert await _answers(edge) == [404, 404, 404]


async def test_the_tokens_end_with_the_entry(clock: list[float]) -> None:
    """Also where the object was not asked, as with an entry an operator deletes."""
    edge = _tunnel()
    guest = await _guest(edge)
    assert await _answers(edge) == [101, 200, 200]
    edge.registry.data.clear()
    clock[0] += session_runtime._ENTRY_TTL_S
    assert await _answers(edge) == [403, 401, 401]
    # Whoever is in stays in, as at the hosted server.
    assert guest.closed is None


async def test_the_tokens_stand_while_the_registry_cannot_be_read(clock: list[float]) -> None:
    edge = _tunnel()
    assert await _answers(edge) == [101, 200, 200]
    edge.registry.fails = True
    clock[0] += session_runtime._ENTRY_TTL_S
    assert await _answers(edge) == [101, 200, 200]


async def test_a_link_that_is_revoked_lets_nobody_in_any_more(clock: list[float]) -> None:
    edge = _tunnel()
    agent, guest = await _agent(edge), await _guest(edge)
    guest.take()
    answer: Any = await handle_tunnel_revoke_tokens(object(), edge.runtime.env, "s1", ADMIN)
    assert answer.status == 200
    clock[0] += session_runtime._ENTRY_TTL_S
    assert await _answers(edge) == [403, 401, 401]

    # As at the hosted server, a token is judged when a socket opens: the guest
    # goes on watching, also when the object slept, and never gets to do more.
    edge.wake()
    await edge.runtime.webSocketMessage(agent, b"\x01\x00$ ")
    assert [frame["data"] for frame in guest.take()] == ["$ "]
    await edge.say(guest, {"type": "hijack_request"})
    assert [frame["message"] for frame in guest.take()] == ["hijack_requires_admin"]
    # The bearer of the deployment is none of the tunnel's tokens.
    assert (await edge.join("/ws/worker/s1/term", bearer(WORKER_BEARER))).closed is None
