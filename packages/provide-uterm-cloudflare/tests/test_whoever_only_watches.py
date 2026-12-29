#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A public session is there for everybody, and whoever is of another tenant only watches it.

They see the terminal. Who is there with them, who did what and whose the
session is, is for its own tenant. Replays ``events``, ``frames`` and the
``presence`` of ``sockets`` of ``tenantaccess_golden.json``.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, Socket
from cf_tenants import CORPUS, SESSIONS, WHO, fleet_of_all

EVENTS = CORPUS["events"]
PUBLIC = EVENTS["session_id"]
OUTSIDER = "alice of globex"
INSIDER = "vic of acme"


def _edge(session_id: str = PUBLIC) -> Edge:
    """A session where people see each other, as its entry in the registry says."""
    return Edge(session_id, Registry({session_id: SESSIONS[session_id] | {"presence": True}}))


async def _sits(edge: Edge, person: str) -> tuple[Socket, list[dict[str, Any]]]:
    socket = await edge.join(f"/ws/browser/{edge.name}/term", WHO[person])
    return socket, socket.take()


def _types(socket: Socket) -> list[str]:
    return [frame["type"] for frame in socket.take()]


@pytest.mark.parametrize("person", CORPUS["people"])
async def test_an_event_says_who_did_it_to_the_sessions_own_tenant(person: str) -> None:
    if person not in CORPUS["lists"]:
        return
    edge = _edge()
    for event in EVENTS["written"]:
        edge.runtime.store.append_event(PUBLIC, event["type"], event["data"])
    inside = person in EVENTS["insiders"]
    wanted = [
        (event["type"], event["data"] if inside else event["watching"])
        for event in EVENTS["written"]
        if inside or event["watching"] is not None
    ]
    for path in ("events", "events/watch?timeout_ms=0"):
        status, answer = await edge.ask(f"/api/sessions/{PUBLIC}/{path}", headers=WHO[person])
        assert (status, [(event["type"], event["data"]) for event in answer["events"]]) == (200, wanted), path
    stream = await _stream(edge, person)
    assert ('"principal"' in stream, "reboot" in stream) == (inside, inside)


async def _stream(edge: Edge, person: str) -> str:
    from cf_session_doubles import request

    answer = await edge.runtime.fetch(request(f"/api/sessions/{PUBLIC}/events/stream", headers=WHO[person]))
    return str(answer.body)


async def test_people_see_each_other_within_the_tenant() -> None:
    terminal = next(one for one in CORPUS["sockets"] if one["path"] == "/ws/browser/{worker_id}/term")
    for session_id in SESSIONS:
        for person, wanted in terminal["answers"][session_id].items():
            if "role" not in wanted:
                continue
            _, frames = await _sits(_edge(session_id), person)
            assert frames[0]["presence_enabled"] == wanted["presence"], (session_id, person)


@pytest.mark.parametrize("sleeps", [False, True])
async def test_whoever_only_watches_meets_nobody(sleeps: bool) -> None:
    edge = _edge()
    outside, _ = await _sits(edge, OUTSIDER)
    inside, frames = await _sits(edge, INSIDER)
    assert [frame["users"] for frame in frames if frame["type"] == "presence_sync"] == [[]]
    other, frames = await _sits(edge, "bob of acme")
    [sync] = [frame for frame in frames if frame["type"] == "presence_sync"]
    assert len(sync["users"]) == 1
    if sleeps:
        edge.wake()
    for socket in (outside, inside, other):
        socket.take()

    await edge.say(outside, {"type": "presence_update", "name": "eve"})
    assert (_types(inside), _types(other)) == ([], [])
    await edge.say(inside, {"type": "presence_update", "name": "vic"})
    assert (_types(outside), _types(other)) == ([], ["presence_update"])

    await edge.runtime.webSocketClose(outside, 1000, "")
    assert (_types(inside), _types(other)) == ([], [])
    watching, _ = await _sits(edge, OUTSIDER)
    await edge.runtime.webSocketClose(inside, 1000, "")
    assert "presence_leave" not in _types(watching)
    assert "presence_leave" in _types(other)


async def test_nobody_is_told_of_others_where_the_entry_does_not_say_so() -> None:
    edge = Edge(PUBLIC, Registry({PUBLIC: SESSIONS[PUBLIC]}))
    inside, frames = await _sits(edge, INSIDER)
    assert frames[0]["presence_enabled"] is False
    other, _ = await _sits(edge, "bob of acme")
    await edge.say(other, {"type": "presence_update", "name": "bob"})
    await edge.hang_up(other)
    assert not {"presence_sync", "presence_update", "presence_leave"} & set(_types(inside))


async def test_the_last_message_after_a_sleep_is_that_somebody_left() -> None:
    edge = _edge()
    inside, _ = await _sits(edge, INSIDER)
    other, _ = await _sits(edge, "bob of acme")
    edge.wake()
    inside.take()
    await edge.hang_up(other)
    assert "presence_leave" in _types(inside)


async def test_nobody_is_told_who_left_a_session_that_was_deleted() -> None:
    edge = _edge()
    inside, _ = await _sits(edge, INSIDER)
    other, _ = await _sits(edge, "bob of acme")
    assert (await edge.ask(f"/api/sessions/{PUBLIC}", method="DELETE", headers=WHO["root"]))[0] == 200
    edge.wake()
    inside.take()
    await edge.hang_up(other)
    assert _types(inside) == []


async def test_whoever_comes_back_still_only_watches() -> None:
    edge = _edge()
    inside, _ = await _sits(edge, INSIDER)
    first, frames = await _sits(edge, OUTSIDER)
    token = frames[0]["resume_token"]
    await edge.runtime.webSocketClose(first, 1006, "")
    again, _ = await _sits(edge, OUTSIDER)
    await edge.say(again, {"type": "resume", "token": token})
    [hello] = [frame for frame in again.take() if frame["type"] == "hello"]
    assert (hello["resumed"], hello["presence_enabled"]) == (True, False)
    edge.wake()
    await edge.say(inside, {"type": "presence_update", "name": "vic"})
    assert _types(again) == []


async def test_whose_a_session_is_is_for_its_own_tenant() -> None:
    edge = _edge()
    for person, whose in ((OUTSIDER, (None, None)), (INSIDER, ("alice", "acme")), ("root", ("alice", "acme"))):
        _, record = await edge.ask(f"/api/sessions/{PUBLIC}", headers=WHO[person])
        assert (record["owner"], record["tenant_id"]) == whose, person
        listed = json.loads((await fleet_of_all().ask("/api/sessions", WHO[person])).body)
        [record] = [record for record in listed if record["session_id"] == PUBLIC]
        assert (record["owner"], record["tenant_id"]) == whose, person
