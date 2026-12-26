#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Only an admin has anything of the shell that runs at the edge.

Its commands reach every session and the registry and do not ask who types
them. So it does not matter whose session it is, who may see it, or who holds a
link to it.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Fleet, Registry, bearer, signed_in
from provide.uterm.api_routes import API_ROUTES, RouteScope

from provide.uterm.tunnel.token_hash import hash_token

SHELL = "ushell-1"
ADMIN = signed_in("admin", "carol")
OTHERS = {
    "its owner": signed_in("operator", "alice"),
    "an operator": signed_in("operator", "bob"),
    "a viewer": signed_in("viewer", "bob"),
}
LINKS = {name: {"cookie": f"uterm_tunnel_{SHELL}={name}"} for name in ("share", "control")}
VISIBILITIES = ("private", "operator", "public")
ROUTES = [
    *((route.method.value, route.template) for route in API_ROUTES if route.scope is RouteScope.SESSION),
    ("POST", "/worker/{session_id}/input_mode"),
    ("POST", "/worker/{session_id}/disconnect_worker"),
    ("POST", "/worker/{session_id}/hijack/acquire"),
    *(("POST", f"/worker/{{session_id}}/hijack/h1/{what}") for what in ("heartbeat", "send", "step", "release")),
    *(("GET", f"/worker/{{session_id}}/hijack/h1/{what}") for what in ("snapshot", "events")),
]
CONNECTORS = {"connector_type": "ushell"}


def _entry(visibility: str = "private") -> dict[str, Any]:
    """A shell that an operator made while everybody could."""
    digests = {f"{name}_token_hash": hash_token(name) for name in LINKS} | {"worker_token_hash": hash_token("agent")}
    return {
        "session_id": SHELL,
        "owner": "alice",
        "connector_type": "ushell",
        "visibility": visibility,
        "share_invite_hash": hash_token("invite"),
        "share_invite_token": "share",
        **digests,
    }


def _shell(visibility: str | None = "private") -> Edge:
    return Edge(SHELL, Registry({SHELL: _entry(visibility)} if visibility else {}))


@pytest.mark.parametrize("who", OTHERS.values(), ids=OTHERS)
@pytest.mark.parametrize("visibility", [*VISIBILITIES, None])
@pytest.mark.parametrize(("method", "template"), ROUTES)
async def test_nobody_else_asks_anything_of_it(
    method: str, template: str, visibility: str | None, who: dict[str, str]
) -> None:
    edge = _shell(visibility)
    before = edge.rows()
    path = template.format(session_id=SHELL, webhook_id="w1")
    assert await edge.ask(path, method=method, body={}, headers=who) == (403, {"error": "forbidden"})
    assert edge.rows() == before


@pytest.mark.parametrize("who", OTHERS.values(), ids=OTHERS)
@pytest.mark.parametrize("visibility", [*VISIBILITIES, None])
async def test_nobody_else_opens_its_terminal(visibility: str | None, who: dict[str, str]) -> None:
    edge = _shell(visibility)
    before = edge.rows()
    status, terminal = await edge.knock(f"/ws/browser/{SHELL}/term", who)
    assert (status, terminal.sent, edge.sockets) == (403, [], [])
    assert edge.runtime._ushell is None
    assert edge.rows() == before


@pytest.mark.parametrize("link", LINKS.values(), ids=LINKS)
async def test_no_link_opens_it(link: dict[str, str]) -> None:
    edge = _shell("public")
    path = f"/api/sessions/{SHELL}"
    assert (await edge.ask(path, headers=link))[0] == 401
    assert (await edge.knock(f"/ws/browser/{SHELL}/term", link))[0] == 401
    for who in OTHERS.values():
        assert (await edge.ask(path, headers={**link, **who}))[0] == 403
        assert (await edge.knock(f"/ws/browser/{SHELL}/term", {**link, **who}))[0] == 403
    assert edge.runtime._ushell is None


@pytest.mark.parametrize("token", [WORKER_BEARER, "agent", "made-up"])
@pytest.mark.parametrize("path", ["/ws/worker/{}/term", "/ws/raw/{}/term", "/tunnel/{}"])
async def test_nothing_connects_to_it_without_a_sign_in(path: str, token: str) -> None:
    # A raw socket types. There is no worker either: the shell is in the object.
    edge = _shell()
    await edge.browser()
    assert (await edge.knock(path.format(SHELL), bearer(token)))[0] == 403
    assert len(edge.sockets) == 1


@pytest.mark.parametrize("visibility", [*VISIBILITIES, None])
async def test_an_admin_uses_it(visibility: str | None) -> None:
    edge = _shell(visibility)
    terminal = await edge.join(f"/ws/browser/{SHELL}/term", {**LINKS["share"], **ADMIN})
    greeted = terminal.take()
    assert next(frame for frame in greeted if frame["type"] == "hello")["role"] == "admin"
    await edge.say(terminal, {"type": "input", "data": "help\r"})
    assert any("sessions" in str(frame.get("data")) for frame in terminal.take())
    assert (await edge.ask(f"/api/sessions/{SHELL}", headers=ADMIN))[0] == 200


async def test_who_needs_no_sign_in_is_an_admin() -> None:
    edge = Edge(SHELL)
    edge.runtime.config.jwt.mode = "dev"
    assert (await edge.knock(f"/ws/browser/{SHELL}/term", {}))[0] == 101


@pytest.mark.parametrize(("who", "status"), [*((who, 403) for who in OTHERS.values()), (ADMIN, 200)])
async def test_only_an_admin_makes_one(who: dict[str, str], status: int) -> None:
    fleet = Fleet()
    answer = await fleet.ask("/api/connect", who, "POST", CONNECTORS)
    assert answer.status == status
    if status == 403:
        assert json.loads(answer.body) == {"error": "forbidden"}
        assert fleet.registry.data == {}
        return
    made = json.loads(answer.body)
    assert made["session_id"].startswith("ushell-")
    assert list(fleet.registry.data) == [f"session:{made['session_id']}"]


@pytest.mark.parametrize("who", OTHERS.values(), ids=OTHERS)
async def test_only_an_admin_has_a_profile_of_one(who: dict[str, str]) -> None:
    fleet = Fleet()
    refused = await fleet.ask("/api/profiles", who, "POST", CONNECTORS)
    assert (refused.status, json.loads(refused.body)) == (403, {"detail": "insufficient privileges"})

    # One that an admin shares, and one that somebody had before.
    made = await fleet.ask("/api/profiles", ADMIN, "POST", {**CONNECTORS, "visibility": "shared"})
    shared = json.loads(made.body)["profile_id"]
    old = {"profile_id": "profile-old", "owner": "alice", "visibility": "shared", **CONNECTORS}
    fleet.registry.data["profile:profile-old"] = json.dumps(old)
    before = dict(fleet.registry.data)
    for profile in (shared, "profile-old"):
        for method, what in (("POST", "/connect"), ("GET", ""), ("PUT", ""), ("DELETE", "")):
            refused = await fleet.ask(f"/api/profiles/{profile}{what}", who, method, {})
            assert (refused.status, json.loads(refused.body)) == (403, {"detail": "insufficient privileges"})
    assert json.loads((await fleet.ask("/api/profiles", who)).body) == []
    assert fleet.registry.data == before
    assert len(json.loads((await fleet.ask("/api/profiles", ADMIN)).body)) == 2
    assert (await fleet.ask(f"/api/profiles/{shared}/connect", ADMIN, "POST")).status == 200


@pytest.mark.parametrize("visibility", VISIBILITIES)
async def test_the_listing_leaves_it_out(visibility: str) -> None:
    fleet = Fleet()
    fleet.registry.say(SHELL, **_entry(visibility))
    fleet.registry.say("s1", session_id="s1", visibility="public")
    for who in OTHERS.values():
        listed = json.loads((await fleet.ask("/api/sessions", who)).body)
        assert [session["session_id"] for session in listed] == ["s1"]
    listed = json.loads((await fleet.ask("/api/sessions", ADMIN)).body)
    assert {session["session_id"] for session in listed} == {SHELL, "s1"}


async def test_no_invitation_leads_to_it() -> None:
    fleet = Fleet()
    fleet.registry.say(SHELL, **_entry("public"))
    for headers in ({}, LINKS["share"], LINKS["control"]):
        assert (await fleet.ask(f"/s/{SHELL}?invite=invite", headers)).status == 404
    assert (await fleet.ask(f"/app/session/{SHELL}", LINKS["control"])).status == 401
    assert (await fleet.ask(f"/api/sessions/{SHELL}", LINKS["control"])).status == 401
    assert fleet.objects == {}


@pytest.mark.parametrize("who", [*OTHERS.values(), ADMIN], ids=[*OTHERS, "an admin"])
async def test_there_are_no_links_to_make(who: dict[str, str]) -> None:
    fleet = Fleet()
    fleet.registry.say(SHELL, **_entry())
    before = dict(fleet.registry.data)
    assert (await fleet.ask(f"/api/tunnels/{SHELL}/tokens/rotate", who, "POST")).status == 404
    assert (await fleet.ask(f"/api/tunnels/{SHELL}/tokens", who, "DELETE")).status == 404
    assert fleet.registry.data == before


async def test_a_name_that_only_looks_like_one_is_an_ordinary_session() -> None:
    edge = Edge("ushells", Registry({"ushells": {"visibility": "public"}}))
    assert (await edge.ask("/api/sessions/ushells", headers=OTHERS["a viewer"]))[0] == 200
    assert (await edge.knock("/ws/browser/ushells/term", OTHERS["a viewer"]))[0] == 101
    assert edge.runtime._ushell is None


async def test_a_restricted_shell_stays_restricted_when_its_first_browser_joins() -> None:
    edge = Edge(SHELL, Registry({SHELL: {**_entry(), "input_mode": "hijack"}}))
    terminal = await edge.join(f"/ws/browser/{SHELL}/term", ADMIN)
    assert edge.runtime.input_mode == "hijack"
    terminal.take()
    await edge.say(terminal, {"type": "input", "data": "help\r"})
    assert not any("sessions" in str(frame.get("data")) for frame in terminal.take())


async def test_a_generated_shell_waits_for_its_description_before_sharing_input() -> None:
    session_id = "ushell-012345abcdef"
    edge = Edge(session_id)
    await edge.join(f"/ws/browser/{session_id}/term", ADMIN)
    assert edge.runtime.input_mode == "hijack"


@pytest.mark.parametrize("mode", ["shared", ""])
async def test_an_unknown_input_mode_is_refused_at_creation(mode: str) -> None:
    fleet = Fleet()
    answer = await fleet.ask("/api/connect", ADMIN, "POST", {**CONNECTORS, "input_mode": mode})
    assert answer.status == 422
    assert fleet.registry.data == {}


@pytest.mark.parametrize("mode", ["open", "hijack"])
async def test_a_shell_remembers_its_mode_after_sleep(mode: str) -> None:
    edge = Edge(SHELL, Registry({SHELL: {**_entry(), "input_mode": mode}}))
    await edge.join(f"/ws/browser/{SHELL}/term", ADMIN)
    assert edge.wake().input_mode == mode


async def test_an_undescribed_generated_shell_does_not_publish_a_guessed_mode() -> None:
    session_id = "ushell-012345abcdef"
    edge = Edge(session_id)
    await edge.join(f"/ws/browser/{session_id}/term", ADMIN)
    assert edge.registry.data == {}
