#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a session is as long as the registry did not say.

A session nobody described is an admin's to see and nobody else's. That is
assumed and not known, so it is put away nowhere, and the registry is asked
again soon.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, signed_in
from provide.uterm.cloudflare.do.session_runtime import runtime as session_runtime
from provide.uterm.cloudflare.state.registry import list_kv_sessions, update_kv_session

PRIVATE: dict[str, Any] = {
    "display_name": "Alice's",
    "connector_type": "shell",
    "created_at": 1000.0,
    "tags": ["a"],
    "visibility": "private",
    "owner": "alice",
    "worker_token_hash": "digest",
}
SESSION = "/api/sessions/s1"


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> list[float]:
    """The time the object goes by, to be moved on."""
    now = [1000.0]
    monkeypatch.setattr(session_runtime, "monotonic", lambda: now[0])
    return now


def _unreadable() -> Registry:
    registry = Registry({"s1": PRIVATE})
    registry.fails = True
    return registry


@pytest.mark.parametrize("registry", [Registry(), _unreadable()], ids=["missing", "unreadable"])
async def test_a_session_nobody_described_is_an_admins_only(registry: Registry) -> None:
    edge = Edge(registry=registry)

    for role in ("viewer", "operator"):
        assert (await edge.ask(SESSION, headers=signed_in(role, "mallory")))[0] == 403
        assert (await edge.ask("/ws/browser/s1/term", headers={**signed_in(role), "Upgrade": "websocket"}))[0] == 403
    status, session = await edge.ask(SESSION, headers=signed_in("admin"))
    assert (status, session["visibility"], session["owner"]) == (200, "private", None)


@pytest.mark.parametrize("registry", [Registry(), _unreadable()], ids=["missing", "unreadable"])
async def test_an_assumption_is_not_put_away(registry: Registry, clock: list[float]) -> None:
    edge = Edge(registry=registry)
    await edge.ask(SESSION, headers=signed_in("viewer", "mallory"))
    assert edge.runtime.store.load_session_meta("s1") is None

    registry.fails = False
    registry.say("s1", **PRIVATE)
    clock[0] += session_runtime._ENTRY_RETRY_S
    assert (await edge.ask(SESSION, headers=signed_in("viewer", "mallory")))[0] == 403
    assert (await edge.ask(SESSION, headers=signed_in("viewer", "alice")))[0] == 200
    stored = edge.runtime.store.load_session_meta("s1")
    assert stored is not None
    assert (stored["visibility"], stored["owner"]) == ("private", "alice")


async def test_the_registry_is_asked_again_soon_and_not_all_the_time(clock: list[float]) -> None:
    edge = Edge()
    for _ in range(3):
        await edge.runtime._ensure_entry()
    assert edge.registry.reads == 1

    clock[0] += session_runtime._ENTRY_RETRY_S
    await edge.runtime._ensure_entry()
    assert edge.registry.reads == 2

    edge.registry.say("s1", **PRIVATE)
    clock[0] += session_runtime._ENTRY_RETRY_S
    await edge.runtime._ensure_entry()
    clock[0] += session_runtime._ENTRY_TTL_S - 1
    await edge.runtime._ensure_entry()
    assert edge.registry.reads == 3


async def test_what_was_learned_once_stands_when_the_registry_forgets_it(clock: list[float]) -> None:
    edge = Edge(registry=Registry({"s1": PRIVATE}))
    await edge.ask(SESSION, headers=signed_in("viewer", "alice"))

    edge.registry.data.clear()
    edge.wake()
    clock[0] += session_runtime._ENTRY_TTL_S
    assert (await edge.ask(SESSION, headers=signed_in("viewer", "alice")))[0] == 200
    assert (await edge.ask(SESSION, headers=signed_in("viewer", "mallory")))[0] == 403


async def test_a_worker_does_not_describe_its_session_to_the_registry() -> None:
    edge = Edge()
    await edge.worker()

    entry = edge.registry.entry("s1")
    assert entry is not None
    assert entry["connected"] is True
    assert "visibility" not in entry
    assert "owner" not in entry
    listed = await list_kv_sessions(edge.runtime.env)
    assert [(row["visibility"], row["owner"], row["display_name"]) for row in listed] == [("private", None, "s1")]

    # Nor does the object take its own entry for a description.
    edge.wake()
    await edge.ask(SESSION, headers=signed_in("admin"))
    assert edge.runtime.store.load_session_meta("s1") is None


async def test_a_worker_leaves_the_description_that_the_object_did_not_see(clock: list[float]) -> None:
    edge = Edge()
    await edge.ask(SESSION, headers=signed_in("admin"))
    edge.registry.say("s1", **PRIVATE)

    await edge.worker()

    entry = edge.registry.entry("s1")
    assert entry is not None
    assert {name: entry[name] for name in PRIVATE} == PRIVATE


async def test_the_state_is_not_written_over_an_entry_that_cannot_be_read() -> None:
    registry = _unreadable()
    await update_kv_session(Edge(registry=registry).runtime.env, "s1", connected=True, meta=PRIVATE)
    assert registry.entry("s1") == PRIVATE


async def test_an_admin_describes_a_session_the_registry_does_not_know() -> None:
    edge = Edge()
    status, session = await edge.ask(SESSION, method="PATCH", body={"visibility": "public"}, headers=signed_in("admin"))
    assert (status, session["visibility"]) == (200, "public")
    edge.wake()
    assert (await edge.ask(SESSION, headers=signed_in("viewer")))[0] == 200


async def test_a_session_that_is_only_renamed_stays_private() -> None:
    edge = Edge()
    status, session = await edge.ask(SESSION, method="PATCH", body={"tags": ["x"]}, headers=signed_in("admin"))
    assert (status, session["visibility"], session["tags"]) == (200, "private", ["x"])


async def test_nobody_describes_a_session_while_the_registry_cannot_be_read() -> None:
    edge = Edge(registry=_unreadable())
    answer = await edge.ask(SESSION, method="PATCH", body={"visibility": "public"}, headers=signed_in("admin"))
    assert answer == (503, {"error": "registry_unavailable"})
    assert edge.runtime.store.load_session_meta("s1") is None


async def test_without_a_registry_a_session_is_an_admins_only() -> None:
    edge = Edge()
    del edge.runtime.env.SESSION_REGISTRY
    assert (await edge.ask(SESSION, headers=signed_in("viewer")))[0] == 403
    assert (await edge.ask(SESSION, headers=signed_in("admin")))[0] == 200
