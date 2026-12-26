#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Sessions belong to a tenant: the people of ``tenantaccess_golden.json`` at the doors of the edge.

What each of them gets is what they get on the hosted server. Where the edge
has another rule about roles, which has nothing to do with tenants, ``_wanted``
says so. Whom a session is not there for gets, at every door there is, the
answer that they get for an id that nobody ever used.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import Fleet, Socket
from cf_tenants import CORPUS, SESSIONS, UNUSED, WHO, fleet_of_all
from provide.uterm.api_routes import API_ROUTE_REGISTRY
from provide.uterm.cloudflare.entry.registry import _extract_worker_id

REACHES_ALL = "root"  # Also a session that nobody described, which is what an unused id is.
SOMETHING = "11111111-2222-4333-8444-555555555555"


def _path(template: str, session_id: str) -> str:
    for name in ("{session_id}", "{worker_id}", "{tunnel_id}"):
        template = template.replace(name, session_id)
    return template.replace("{hijack_id}", SOMETHING).replace("{webhook_id}", SOMETHING)


def _is_at_the_edge(door: dict[str, Any]) -> bool:
    path = _path(door["path"], UNUSED).partition("?")[0]
    return (
        path.startswith("/app/")
        or API_ROUTE_REGISTRY.match(door["method"], path) is not None
        or (_extract_worker_id(path) is not None and "/gui/" not in path)
    )


DOORS = {f"{door['method']} {door['path']}": door for door in CORPUS["doors"] if _is_at_the_edge(door)}

_HIJACK = "/worker/{worker_id}/hijack/{hijack_id}"
# Here these take an admin of the session, as making a hijack does everywhere.
_FOR_ITS_ADMINS = {
    "POST /api/sessions/{session_id}/mode",
    "POST /worker/{worker_id}/input_mode",
    f"GET {_HIJACK}/snapshot",
    f"GET {_HIJACK}/events",
}
# And these its owner or an admin of it, as disconnecting does everywhere.
_FOR_WHOSE_IT_IS = {
    "DELETE /api/sessions/{session_id}",
    "POST /api/sessions/{session_id}/analyze",
    "POST /worker/{worker_id}/disconnect_worker",
}
# A hijack that ended is here one that is somebody else's.
_OF_A_HIJACK = {f"POST {_HIJACK}/send", f"POST {_HIJACK}/step"}


def _wanted(door: str, person: str, session_id: str) -> Any:
    """What the hosted server answers, but for where the edge has another rule about roles."""
    if door.startswith("GET /app/"):
        return "let in"  # A page is the same for everybody, and asks the API for what it shows.
    if door in _FOR_ITS_ADMINS:
        door = "POST /worker/{worker_id}/hijack/acquire"
    if door in _FOR_WHOSE_IT_IS:
        door = "POST /api/sessions/{session_id}/disconnect"
    answer = CORPUS_KIND[door][session_id][person]
    return "refused" if door in _OF_A_HIJACK and answer == "let in" else answer


def _kind(answer: Any) -> Any:
    return "let in" if isinstance(answer, int) else answer


CORPUS_KIND = {
    f"{door['method']} {door['path']}": {
        session_id: {person: _kind(answer) for person, answer in answers.items()}
        for session_id, answers in door["answers"].items()
    }
    for door in CORPUS["doors"]
}


async def _answer(door: dict[str, Any], session_id: str, person: str) -> tuple[int, str]:
    body = door.get("body")
    if body is not None and "url" in body:
        body = {"url": "https://hooks.example.com/hook"}  # The corpus' own is one that no Worker may send to.
    answer = await fleet_of_all().ask(_path(door["path"], session_id), WHO[person], door["method"], body)
    # A recording is a stream, which is read to its end.
    text = answer.body.text() if hasattr(answer.body, "text") else str(answer.body)
    return answer.status, text.replace(session_id, "*")


@pytest.mark.parametrize("door", DOORS)
async def test_everybody_gets_at_a_door_what_the_hosted_server_gives_them(door: str) -> None:
    got, wanted = {}, {}
    for session_id, answers in CORPUS_KIND[door].items():
        for person in answers:
            status, body = given = await _answer(DOORS[door], session_id, person)
            wanted[session_id, person] = _wanted(door, person, session_id)
            if status == 404 and person != REACHES_ALL and given == await _answer(DOORS[door], UNUSED, person):
                got[session_id, person] = "not there"
            else:
                got[session_id, person] = "refused" if status == 403 else "let in"
            assert status < 500, body
    assert got == wanted


@pytest.mark.parametrize("door", DOORS)
async def test_nothing_says_that_there_is_a_session_of_another_tenant(door: str) -> None:
    told_apart = [
        (session_id, person)
        for session_id, answers in CORPUS_KIND["GET /api/sessions/{session_id}"].items()
        for person, answer in answers.items()
        if answer == "not there"
        and await _answer(DOORS[door], session_id, person) != await _answer(DOORS[door], UNUSED, person)
    ]
    assert told_apart == []


@pytest.mark.parametrize("person", CORPUS["lists"])
async def test_a_listing_and_an_order_to_delete_everything_stay_within_the_tenant(person: str) -> None:
    fleet, expected = fleet_of_all(), CORPUS["lists"][person]
    listed = json.loads((await fleet.ask("/api/sessions", WHO[person])).body)
    assert sorted(row["session_id"] for row in listed) == expected["listed"]
    assert {row["session_id"]: row["tenant_id"] for row in listed} == {
        session_id: SESSIONS[session_id]["tenant_id"] for session_id in expected["listed"]
    }
    assert {row["session_id"]: row["owner"] for row in listed} == expected["owners"]
    for session_id, owner in expected["owners"].items():
        record = json.loads((await fleet.ask(f"/api/sessions/{session_id}", WHO[person])).body)
        assert (record["owner"], record["tenant_id"]) == (owner, SESSIONS[session_id]["tenant_id"])
    answer = await fleet.ask("/api/sessions", WHO[person], "DELETE", {"filter": {}})
    assert answer.status == expected["bulk_delete"]
    left = {key.removeprefix("session:") for key in fleet.registry.data}
    assert sorted(SESSIONS.keys() - left) == expected["deleted"]


async def _hello(fleet: Fleet, session_id: str, headers: dict[str, str]) -> tuple[int, Any, Socket]:
    fleet._object(session_id)
    status, socket = await fleet.objects[session_id].knock(f"/ws/browser/{session_id}/term", headers)
    role = next((frame["role"] for frame in socket.take() if frame["type"] == "hello"), None)
    return status, role, socket


@pytest.mark.parametrize("person", CORPUS["people"])
async def test_a_terminal_opens_to_whom_it_does_on_the_hosted_server(person: str) -> None:
    """The edge turns a caller away before the socket opens: 404 as for any id, or 403 within the tenant."""
    terminal = next(one for one in CORPUS["sockets"] if one["path"] == "/ws/browser/{worker_id}/term")
    for session_id, answers in terminal["answers"].items():
        if person not in answers:
            continue
        status, role, _socket = await _hello(fleet_of_all(), session_id, WHO[person])
        assert role == answers[person].get("role"), session_id
        there = CORPUS_KIND["GET /api/sessions/{session_id}"].get(session_id, {}).get(person, "not there")
        assert status == (101 if role else 404 if there == "not there" else 403), session_id
