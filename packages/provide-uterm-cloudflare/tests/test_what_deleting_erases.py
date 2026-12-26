#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A deleted session keeps nothing but the fact that it was deleted.

The object lives on for good, so that whatever stays in its database stays for
good as well: the keys that webhooks are signed with, the tokens and digests,
and all that the terminal showed.
"""

from __future__ import annotations

import asyncio
import json

import pytest
from cf_session_doubles import Edge, Fleet, Registry, signed_in

from provide.uterm.tunnel.token_hash import hash_token

SECRETS = ("the-signing-key", "the-secret-on-the-screen", "a-resume-token", hash_token("agent"), "the-owner")


async def _used() -> Edge:
    """A session that has something in every table."""
    entry = {"visibility": "public", "owner": "the-owner", "worker_token_hash": hash_token("agent")}
    edge = Edge(registry=Registry({"s1": entry}))
    worker = await edge.worker()
    await edge.browser()
    await edge.say(worker, {"type": "snapshot", "screen": "the-secret-on-the-screen", "ts": 1.0})
    store = edge.runtime.store
    store.save_webhook("w1", "s1", "https://hooks.example.test/", secret="the-signing-key")  # pragma: allowlist secret
    store.create_resume_token("a-resume-token", "s1", "admin", 600.0)
    store.save_tunnel_invite_state("s1", {"_consumed_invite_hashes": {"viewer": hash_token("agent")}})
    status, _ = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=signed_in())
    assert status == 200
    return edge


def _all_that_is_stored(edge: Edge) -> str:
    return "\n".join(edge.database.iterdump())


async def _delete(edge: Edge) -> None:
    assert (await edge.ask("/api/sessions/s1", method="DELETE", headers=signed_in()))[0] == 200


async def test_nothing_of_the_session_is_left() -> None:
    edge = await _used()
    before = edge.rows()
    assert set(before) == {
        "resume_tokens",
        "runtime_activations",
        "session_events",
        "session_meta",
        "session_state",
        "tunnel_invite_state",
        "webhooks",
    }
    assert all(secret in _all_that_is_stored(edge) for secret in SECRETS)
    await _delete(edge)
    assert edge.rows() == {"runtime_activations": 1, "session_state": 1}
    assert [secret for secret in SECRETS if secret in _all_that_is_stored(edge)] == []


async def test_it_stays_deleted() -> None:
    edge = await _used()
    await _delete(edge)
    deleted_at = edge.runtime.store.load_session("s1")["deleted_at"]
    edge.wake()
    assert (await edge.ask("/api/sessions/s1", headers=signed_in()))[0] == 404
    assert edge.runtime.store.load_session("s1")["deleted_at"] == deleted_at


async def test_one_that_was_deleted_before_is_erased_when_it_is_asked_for() -> None:
    edge = await _used()
    edge.database.execute("UPDATE session_state SET deleted_at = 1000.0")
    edge.wake()
    assert edge.rows() == {"runtime_activations": 1, "session_state": 1}
    assert edge.runtime.store.load_session("s1")["deleted_at"] == 1000.0


async def test_what_was_under_way_writes_nothing_any_more() -> None:
    edge = await _used()
    runtime = edge.runtime
    await _delete(edge)
    await runtime.broadcast_worker_frame({"type": "term", "data": "too late"})
    runtime.store.save_webhook("w2", "s1", "https://hooks.example.test/")
    await asyncio.sleep(0)
    assert edge.rows() == {"runtime_activations": 1, "session_state": 1}


async def test_nobody_joins_who_was_let_in_just_before() -> None:
    """The registry was asked, and the session deleted until the answer came."""
    edge = await _used()
    edge.wake()
    answer, asked = asyncio.Event(), asyncio.Event()
    get = edge.registry.get

    async def slow(key: str) -> object:
        asked.set()
        await answer.wait()
        return await get(key)

    edge.registry.get = slow  # type: ignore[method-assign]
    arriving = asyncio.create_task(edge.knock("/ws/browser/s1/term", signed_in()))
    await asked.wait()
    edge.registry.get = get  # type: ignore[method-assign]
    await _delete(edge)
    answer.set()
    status, _ = await arriving
    assert status == 404


async def test_a_session_that_cannot_be_erased_is_not_deleted(monkeypatch: pytest.MonkeyPatch) -> None:
    """It would be back after the next hibernation."""
    edge = await _used()

    def fail(*_args: object) -> None:
        raise RuntimeError("the disk is full")

    monkeypatch.setattr(edge.runtime.store, "erase", fail)
    with pytest.raises(RuntimeError, match="the disk is full"):
        await edge.ask("/api/sessions/s1", method="DELETE", headers=signed_in())
    assert (await edge.ask("/api/sessions/s1", headers=signed_in()))[0] == 200
    assert json.loads(edge.registry.data["session:s1"])["owner"] == "the-owner"


async def test_an_object_that_was_asked_for_nothing_before_is_deleted_like_any_other() -> None:
    fleet = Fleet()
    fleet.registry.say("s1", owner="alice", visibility="private")
    answer = await fleet.ask("/api/sessions/s1", signed_in(), "DELETE")
    assert (answer.status, fleet.registry.data) == (200, {})
    assert (await fleet.ask("/api/sessions/s1", signed_in())).status == 404
    assert fleet.objects["s1"].rows() == {"session_state": 1}
