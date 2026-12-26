#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""DELETE /api/sessions ends the sessions it was asked to end, and no others.

It took every entry out of the registry, whatever the filter said, and none of
the sessions noticed: their sockets stayed open, and the entries came back.
"""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Registry, _js, request, signed_in
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default


class _Fleet:
    """Two sessions with a worker, and one whose worker has left."""

    def __init__(self) -> None:
        described = {"visibility": "public", "owner": None}
        self.registry = Registry({name: {"session_id": name, **described} for name in ("s1", "s2", "s3")})
        self.registry.data["profile:p1"] = "{}"
        self.edges = {name: Edge(name, self.registry) for name in ("s1", "s2", "s3")}
        self.workers: dict[str, Any] = {}
        self.unreachable: set[str] = set()
        self.refusing: set[str] = set()

    async def start(self) -> _Fleet:
        for name, edge in self.edges.items():
            self.workers[name] = await edge.worker()
        await self.edges["s3"].runtime.webSocketClose(self.workers["s3"], 1000, "")
        return self

    def _object(self, name: str) -> SimpleNamespace:
        async def fetch(asked: Any) -> Any:
            if name in self.unreachable:
                raise RuntimeError("the object is overloaded")
            if name in self.refusing:
                return SimpleNamespace(status=503)
            with _js(WebSocketPair=None):
                return await self.edges[name].runtime.fetch(asked)

        return SimpleNamespace(fetch=fetch)

    async def delete(self, body: object, role: str = "admin") -> tuple[int, Any]:
        env = SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN=WORKER_BEARER,
            SESSION_REGISTRY=self.registry,
            SESSION_RUNTIME=SimpleNamespace(idFromName=lambda name: name, get=self._object),
        )
        asked = request("/api/sessions", method="DELETE", body=body, headers=signed_in(role))
        response: Any = await Default(None, env).fetch(asked)
        return response.status, json.loads(response.body)

    @property
    def left(self) -> list[str]:
        return sorted(self.registry.data)

    @property
    def closed(self) -> list[object]:
        return [self.workers[name].closed for name in ("s1", "s2")]


async def test_all_sessions_end() -> None:
    fleet = await _Fleet().start()
    assert await fleet.delete({}) == (200, {"ok": True, "deleted": 3})
    assert fleet.left == ["profile:p1"]
    assert fleet.closed == [(1001, "session deleted")] * 2
    for name, edge in fleet.edges.items():
        assert (await edge.ask(f"/api/sessions/{name}", headers=signed_in()))[0] == 404


async def test_only_the_ones_in_a_state_end() -> None:
    fleet = await _Fleet().start()
    assert await fleet.delete({"filter": {"state": "stopped"}}) == (200, {"ok": True, "deleted": 1})
    assert fleet.left == ["profile:p1", "session:s1", "session:s2"]
    assert fleet.closed == [None, None]


@pytest.mark.parametrize("entry", ["{", "[]"])
async def test_an_entry_that_is_none_is_in_no_state(entry: str) -> None:
    fleet = await _Fleet().start()
    fleet.registry.data["session:s3"] = entry
    assert (await fleet.delete({"filter": {"state": "stopped"}}))[1]["deleted"] == 0
    assert (await fleet.delete({}))[1]["deleted"] == 3


@pytest.mark.parametrize(
    "asked",
    [
        {"filter": "all"},
        {"filter": {"older_than_s": 60}},
        {"filter": {"status": "stopped"}},
        {"filter": {"state": None}},
        [],
        None,
    ],
)
async def test_what_cannot_be_told_apart_is_not_deleted(asked: object) -> None:
    """The edge does not know since when a session has been stopped, nor what a broken body meant."""
    fleet = await _Fleet().start()
    assert (await fleet.delete(asked))[0] == 422
    assert len(fleet.left) == 4


@pytest.mark.parametrize("trouble", ["unreachable", "refusing"])
async def test_a_session_that_is_not_deleted_stays_listed(trouble: str) -> None:
    fleet = await _Fleet().start()
    getattr(fleet, trouble).add("s2")
    assert await fleet.delete({}) == (200, {"ok": False, "deleted": 2, "failed": ["s2"]})
    assert fleet.left == ["profile:p1", "session:s2"]


async def test_more_than_the_registry_lists_at_once() -> None:
    fleet = await _Fleet().start()
    fleet.registry.page_size = 2
    assert (await fleet.delete({}))[1]["deleted"] == 3
    assert fleet.left == ["profile:p1"]


async def test_without_a_registry_nothing_can_be_told() -> None:
    fleet = await _Fleet().start()
    fleet.registry = None  # type: ignore[assignment]
    assert (await fleet.delete({}))[0] == 500


async def test_nobody_but_an_admin_deletes() -> None:
    fleet = await _Fleet().start()
    assert (await fleet.delete({}, role="operator"))[0] == 403
    assert len(fleet.left) == 4


async def test_nobody_but_the_worker_deletes_like_that() -> None:
    edge = Edge()
    for headers in ({}, signed_in(), {"X-Provide-Uterm-Internal": "made-up"}):
        assert (await edge.ask("/_internal/tunnel-invite/s1/delete", method="POST", headers=headers))[0] == 404
    assert (await edge.ask("/api/sessions/s1", headers=signed_in()))[0] == 200
