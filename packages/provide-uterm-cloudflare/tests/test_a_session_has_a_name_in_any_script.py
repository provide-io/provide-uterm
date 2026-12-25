#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session may be called what its people call it, and is found by that everywhere."""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any
from urllib.parse import quote

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Registry, bearer, request, signed_in
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default

NAMES = ["büro", "端末-1", "сервер_٣", "a" * 200, "端" * 66]
NO_NAMES = {
    "a number that is no digit": "x²",
    "a fraction": "½",
    "a space": "a b",
    "a dot": "a.b",
    "an accent of its own": "e\u0301",
    "one byte too long": "a" * 201,
    "too long in bytes": "端" * 67,
    "encoded twice": "b%C3%BCro",
    "no text": "\udcff",
}


class Fleet:
    """The Worker before real objects."""

    def __init__(self) -> None:
        self.registry = Registry()
        self.objects: dict[str, Edge] = {}
        env = SimpleNamespace(
            AUTH_MODE="jwt",
            JWT_JWKS_URL=JWKS_URL,
            WORKER_BEARER_TOKEN=WORKER_BEARER,
            SESSION_REGISTRY=self.registry,
            SESSION_RUNTIME=SimpleNamespace(idFromName=lambda name: name, get=self._object),
        )
        self.worker = Default(None, env)

    def _object(self, name: str) -> Any:
        if name not in self.objects:
            self.objects[name] = Edge(name, self.registry)
        return SimpleNamespace(fetch=self.objects[name].runtime.fetch)

    async def ask(self, path: str, headers: dict[str, str], method: str = "GET", body: object = None) -> Any:
        return await self.worker.fetch(request(path, method=method, body=body, headers=headers))


def _encoded(name: str) -> str:
    return quote(name, safe="", errors="surrogateescape")


@pytest.mark.parametrize("name", NAMES)
@pytest.mark.parametrize("knows_its_name", [True, False])
async def test_it_is_found_by_it(name: str, knows_its_name: bool) -> None:
    fleet = Fleet()
    path = _encoded(name)
    edge = fleet.objects[name] = Edge(name, fleet.registry)
    edge.knows_its_name = knows_its_name
    edge.wake()
    worker = await edge.join(f"/ws/worker/{path}/term", bearer(WORKER_BEARER))
    await edge.say(worker, {"type": "snapshot", "screen": "$ ", "ts": 1.0})
    assert edge.runtime.worker_id == name
    assert list(fleet.registry.data) == [f"session:{name}"]

    admin = signed_in()
    listed = await fleet.ask("/api/sessions", admin)
    assert [session["session_id"] for session in json.loads(listed.body)] == [name]
    for what in (f"/api/sessions/{path}", f"/api/sessions/{path}/snapshot", f"/app/operator/{path}"):
        assert (await fleet.ask(what, admin)).status == 200
    for what in (f"/worker/{path}/input_mode", f"/worker/{path}/hijack/acquire"):
        assert (await fleet.ask(what, admin, "POST", {"input_mode": "hijack"})).status == 200
    assert (await fleet.ask(f"/api/sessions/{path}", admin, "DELETE")).status == 200
    assert fleet.registry.data == {}
    assert list(fleet.objects) == [name]


@pytest.mark.parametrize("name", NO_NAMES.values(), ids=NO_NAMES)
async def test_what_is_no_name_wakes_nothing(name: str) -> None:
    fleet = Fleet()
    path = _encoded(name)
    upgrade = {"Upgrade": "websocket", **bearer(WORKER_BEARER)}
    for what in (f"/ws/worker/{path}/term", f"/ws/raw/{path}/term", f"/tunnel/{path}"):
        assert (await fleet.ask(what, upgrade)).status == 404
    for what in (f"/worker/{path}/input_mode", f"/api/sessions/{path}/clear"):
        assert (await fleet.ask(what, signed_in(), "POST", {})).status in {404, 422}
    for what in (f"/api/sessions/{path}", f"/app/session/{path}", f"/s/{path}"):
        assert (await fleet.ask(what, signed_in())).status in {404, 422}
    assert fleet.objects == {}


async def test_an_encoded_slash_is_a_slash_to_the_worker_and_the_object() -> None:
    fleet = Fleet()
    answer = await fleet.ask("/api/sessions/s1%2Fsnapshot", signed_in())
    assert answer.status == 200
    assert '"snapshot"' in answer.body
    assert list(fleet.objects) == ["s1"]


async def test_nobody_is_nobody_to_an_object_that_does_not_know_its_name() -> None:
    edge = Edge()
    edge.knows_its_name = False
    edge.wake()
    assert (await edge.ask("/_internal/tunnel-invite//redeem", method="POST"))[0] == 404
    assert edge.runtime.worker_id == "default"


@pytest.mark.parametrize(
    ("name", "file"),
    [("s1", 'filename="s1.jsonl"'), ("büro", "filename*=UTF-8''b%C3%BCro.jsonl")],
)
async def test_its_recording_is_a_file_of_that_name(name: str, file: str) -> None:
    fleet = Fleet()
    answer = await fleet.ask(f"/api/sessions/{_encoded(name)}/recording/download", signed_in())
    assert answer.headers["content-disposition"] == f"attachment; {file}"
    answer.body.cancel()
