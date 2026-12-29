#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What somebody makes is of their tenant, and what the hosted server says of it holds at the edge.

A session and a profile are of the tenant of whoever makes them, and nobody can
say another. Replays ``makes``, ``profiles``, ``logins`` and ``leases`` of
``tenantaccess_golden.json``.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Fleet, Registry, Socket, bearer, signed_in
from cf_tenants import CORPUS, WHO
from cf_tokens import signed

from provide.uterm.tunnel.token_hash import hash_token

PROFILE = {"name": "p", "connector_type": "ssh", "host": "192.0.2.1"}
# What the hosted server makes sessions with, too, is not at the edge.
MAKES = [make for make in CORPUS["makes"] if make["path"] != "/api/sessions"]
LOGIN = {"event": "open", "username": "alice", "tty": "pts/7"}
LOGIN_ID = "pam-alice-7"
CONTROL = "the-token-of-the-control-link"


def _read(answer: Any) -> Any:
    return json.loads(answer.body)


async def _profile(fleet: Fleet, of: str = "alice of acme", **fields: Any) -> dict[str, Any]:
    return dict(_read(await fleet.ask("/api/profiles", WHO[of], "POST", PROFILE | fields)))


async def _made(make: dict[str, Any], person: str, **said: Any) -> tuple[Fleet, Any]:
    fleet = Fleet()
    fleet.registry.say("acmes-private", owner="alice", tenant_id="acme", visibility="private")
    of = "alice of acme" if make["method"] == "PUT" else person
    profile = await _profile(fleet, of) if "{profile_id}" in make["path"] else {"profile_id": ""}
    path = make["path"].format(profile_id=profile["profile_id"])
    return fleet, await fleet.ask(path, WHO[person], make["method"], make["body"] | said)


@pytest.mark.parametrize("make", MAKES, ids=lambda make: f"{make['method']} {make['path']}")
async def test_what_somebody_makes_is_of_their_tenant(make: dict[str, Any]) -> None:
    for person, tenant in (make["tenant_id"] or {}).items():
        fleet, answer = await _made(make, person)
        assert answer.status in {200, 201}, answer.body
        made = json.loads(fleet.registry.data[list(fleet.registry.data)[-1]])
        assert made["tenant_id"] == tenant, person


@pytest.mark.parametrize("said", ["globex", "acme", None])
@pytest.mark.parametrize("make", MAKES, ids=lambda make: f"{make['method']} {make['path']}")
async def test_nobody_says_whose_something_is(make: dict[str, Any], said: str | None) -> None:
    fleet, answer = await _made(make, "boss of acme", tenant_id=said)
    assert (answer.status, list(_read(answer).values())) == (
        make["refused"]["status"],
        [make["refused"]["body"]["detail"]],
    )
    assert not any("globex" in entry for entry in fleet.registry.data.values())


@pytest.mark.parametrize("expected", CORPUS["profiles"], ids=lambda expected: expected["visibility"])
async def test_a_profile_is_of_a_tenant(expected: dict[str, Any]) -> None:
    for door, answers in expected["answers"].items():
        method, _, template = door.partition(" ")
        for person, wanted in answers.items():
            fleet = Fleet()
            profile_id = (await _profile(fleet, visibility=expected["visibility"]))["profile_id"]
            answer = await fleet.ask(template.format(profile_id=profile_id), WHO[person], method, {})
            unused = await fleet.ask(template.format(profile_id="none"), WHO[person], method, {})
            if wanted == "not there":
                assert (answer.status, answer.body.replace(profile_id, "none")) == (404, unused.body)
            else:
                assert answer.status == (403 if wanted == "refused" else wanted), door
            listed = _read(await fleet.ask("/api/profiles", WHO[person]))
            assert bool(listed) == (expected["listed"][person] and method + str(wanted) != "DELETE200"), person


@pytest.mark.parametrize("make", [make for make in MAKES if make["method"] == "POST"], ids=lambda make: make["path"])
async def test_whoever_may_only_watch_makes_nothing(make: dict[str, Any]) -> None:
    fleet = Fleet()
    profile = await _profile(fleet, visibility="shared")
    before = dict(fleet.registry.data)
    path = make["path"].format(profile_id=profile["profile_id"])
    answer = await fleet.ask(path, WHO["vic of acme"], "POST", make["body"])
    assert (answer.status, fleet.registry.data) == (403, before)


async def test_an_admin_of_one_session_may_make_others() -> None:
    """The claim confines what they are an admin of, as on the hosted server, and not that they may work."""
    claims = {"sub": "ann", "roles": ["admin"], "admin_session_scope": "s1", "exp": 4_102_444_800}
    fleet = Fleet()
    answer = await fleet.ask("/api/connect", bearer(signed(claims)), "POST", {})
    assert (answer.status, _read(answer)["owner"]) == (200, "ann")


async def test_only_an_admin_without_a_tenant_has_a_shell() -> None:
    """Its commands reach every session and the registry itself."""
    for person, status in (("root", 201), ("boss of acme", 403), ("alice of none", 403)):
        fleet = Fleet()
        for path, body in (
            ("/api/connect", {"connector_type": "ushell"}),
            ("/api/profiles", {"name": "sh", "connector_type": "ushell"}),
        ):
            answer = await fleet.ask(path, WHO[person], "POST", body)
            assert (403 if answer.status == 403 else 201) == status, (path, person)

    fleet = Fleet()
    made = _read(await fleet.ask("/api/connect", WHO["root"], "POST", {"connector_type": "ushell"}))
    path = f"/api/sessions/{made['session_id']}"
    assert (await fleet.ask(path, WHO["root"])).status == 200
    assert (await fleet.ask(path, WHO["boss of acme"])).status == 403
    assert made["session_id"] not in (await fleet.ask("/api/sessions", WHO["boss of acme"])).body


@pytest.mark.parametrize("login", CORPUS["logins"], ids=lambda login: f"{login['event']} by {login['by']}")
async def test_a_login_ends_with_its_own_tenant(login: dict[str, Any]) -> None:
    fleet = Fleet()
    assert (await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN)).status == 200
    answer = await fleet.ask("/api/pam-events", WHO[login["by"]], "POST", LOGIN | {"event": login["event"]})
    entry = fleet.registry.entry(LOGIN_ID)
    assert (answer.status, entry is not None) == (login["status"], login["there"])
    assert entry is None or entry["tenant_id"] == "acme"


async def test_a_login_waits_for_a_registry_that_can_be_read() -> None:
    fleet = Fleet()
    fleet.registry.fails = True
    for event in ("open", "close"):
        assert (await fleet.ask("/api/pam-events", WHO["root"], "POST", LOGIN | {"event": event})).status == 503


async def _sits(edge: Edge, person: str) -> Socket:
    return await edge.join(f"/ws/browser/{edge.name}/term", WHO[person])


async def test_the_next_login_with_an_id_has_nothing_of_the_one_before() -> None:
    fleet = Fleet()
    await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN)
    session = f"/api/sessions/{LOGIN_ID}"
    assert (await fleet.ask(session, WHO["alice of acme"])).status == 200
    edge = fleet.objects[LOGIN_ID]
    worker, watching = await edge.arriving_worker(), await _sits(edge, "alice of acme")
    await edge.say(worker, {"type": "snapshot", "screen": "of acme", "cols": 80, "rows": 25})
    edge.runtime.input_mode = "open"
    assert "of acme" in str((await edge.ask(f"{session}/snapshot", headers=WHO["alice of acme"]))[1])
    await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN | {"event": "close"})

    # The registry goes on showing the old one; the object knows better at once.
    before = dict(fleet.registry.data)
    assert (await fleet.ask("/api/pam-events", WHO["alice of globex"], "POST", LOGIN)).status == 200
    entry, fleet.registry.data = fleet.registry.data, before
    assert (worker.closed, watching.closed) == ((1001, "session deleted"), (1001, "session deleted"))
    for sleeps in (False, True):
        if sleeps:
            edge.wake()
        assert (await fleet.ask(session, WHO["alice of acme"])).status == 404
        record = _read(await fleet.ask(session, WHO["alice of globex"]))
        assert (record["tenant_id"], record["input_mode"], record["connected"]) == ("globex", "hijack", False)
    assert "of acme" not in str(await edge.ask(f"{session}/snapshot", headers=WHO["alice of globex"]))
    assert "of acme" not in str(await edge.ask(f"{session}/events", headers=WHO["alice of globex"]))

    # And it leaves the entry alone that the registry still shows of the other.
    fleet.registry.data = {
        f"session:{LOGIN_ID}": json.dumps({"owner": "alice", "tenant_id": "acme", "visibility": "operator"})
    }
    await edge.arriving_worker()
    assert (fleet.registry.entry(LOGIN_ID) or {})["tenant_id"] == "acme"
    fleet.registry.data = entry
    await edge.runtime.alarm()
    now = fleet.registry.entry(LOGIN_ID) or {}
    assert (now["tenant_id"], now["connected"]) == ("globex", True)


@pytest.mark.parametrize("evicted", [None, "before the login", "after the login"])
@pytest.mark.parametrize("tenant", ["acme", "globex"])
async def test_a_login_begins_anew_after_somebody_deleted_its_session(tenant: str, evicted: str | None) -> None:
    fleet, session = Fleet(), f"/api/sessions/{LOGIN_ID}"
    alice, admin = WHO[f"alice of {tenant}"], WHO["root"]
    await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN)
    edge = fleet.objects[LOGIN_ID]
    worker = await edge.arriving_worker()
    await edge.say(worker, {"type": "worker_hello", "input_mode": "open"})
    await edge.say(worker, {"type": "snapshot", "screen": "of before", "cols": 80, "rows": 25})
    assert (await fleet.ask(session, admin, "DELETE")).status == 200
    if evicted == "before the login":
        edge.wake()
    # Neither a worker nor whoever asks brings it back.
    assert (await edge.knock(f"/ws/worker/{LOGIN_ID}/term", bearer(WORKER_BEARER)))[0] == 404
    assert (await fleet.ask(session, admin)).status == 404

    answer = await fleet.ask("/api/pam-events", alice, "POST", LOGIN)
    assert (answer.status, _read(answer)) == (200, {"ok": True, "session_id": LOGIN_ID, "action": "created"})
    # What is left of the worker of before says that it is gone.
    await edge.runtime.webSocketClose(worker, 1001, "")
    if evicted == "after the login":
        edge.wake()
    said = _read(await fleet.ask(session, alice))
    assert (said["owner"], said["tenant_id"], said["connected"]) == ("alice", tenant, False)
    assert (said["lifecycle_state"], said["input_mode"]) == ("stopped", "hijack")
    for path in ("snapshot", "events"):
        assert "of before" not in str(await edge.ask(f"{session}/{path}", headers=alice))
    assert _read(await fleet.ask(f"{session}/events", alice))["events"] == []
    stranger = WHO["alice of globex" if tenant == "acme" else "alice of acme"]
    assert (await fleet.ask(session, stranger)).status == 404

    await edge.arriving_worker()
    assert (fleet.registry.entry(LOGIN_ID) or {})["connected"] is True
    edge.wake()
    assert _read(await fleet.ask(session, alice))["connected"] is True
    assert (await fleet.ask(session, admin, "DELETE")).status == 200
    assert (await fleet.ask(session, alice)).status == 404


async def test_the_same_login_again_is_the_same_session() -> None:
    fleet = Fleet()
    await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN)
    edge = fleet.objects[LOGIN_ID]
    worker = await edge.arriving_worker()
    await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN)
    assert worker.closed is None


async def test_a_login_that_its_session_cannot_be_told_of_is_not_reported() -> None:
    fleet = Fleet()

    async def gone(_request: object) -> Any:
        raise RuntimeError("no object")

    fleet.objects[LOGIN_ID] = Edge(LOGIN_ID, fleet.registry)
    fleet.objects[LOGIN_ID].runtime.fetch = gone  # type: ignore[method-assign]
    answer = await fleet.ask("/api/pam-events", WHO["alice of acme"], "POST", LOGIN)
    assert (answer.status, _read(answer), fleet.registry.data) == (503, {"error": "session_unreachable"}, {})


@pytest.mark.parametrize(
    "lease", CORPUS["leases"], ids=lambda lease: f"{lease['held_by']}, by {lease['released_by']} {lease['link']}"
)
async def test_a_lease_is_of_somebody_of_a_tenant(lease: dict[str, Any]) -> None:
    said = {"owner": "alice", "tenant_id": "acme", "visibility": "private", "control_token_hash": hash_token(CONTROL)}
    edge = Edge(registry=Registry({"s1": {"session_id": "s1", **said}}))
    await edge.join("/ws/worker/s1/term", bearer(WORKER_BEARER))
    link = {"cookie": f"uterm_tunnel_s1={CONTROL}"}

    holder = WHO[lease["held_by"]] | (link if "globex" in lease["held_by"] else {})
    status, held = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={"lease_s": 60}, headers=holder)
    assert status == 200, held
    headers = WHO[lease["released_by"]] | (link if lease["link"] else {})
    release = f"/worker/s1/hijack/{held['hijack_id']}/release"
    assert (await edge.ask(release, method="POST", body={}, headers=headers))[0] == lease["status"]


async def test_a_database_from_before_there_were_tenants_goes_on() -> None:
    edge = Edge(registry=Registry({"s1": {"session_id": "s1", "owner": "alice", "visibility": "private"}}))
    assert (await edge.ask("/api/sessions/s1", headers=signed_in("viewer", "alice")))[0] == 200
    edge.database.execute("ALTER TABLE session_meta DROP COLUMN tenant_id")
    edge.registry.data.clear()
    edge.wake()
    assert (await edge.ask("/api/sessions/s1", headers=signed_in("viewer", "alice")))[0] == 200
    assert (await edge.ask("/api/sessions/s1", headers=signed_in("viewer", "alice", "acme")))[0] == 404


@pytest.mark.parametrize("wrong", ["no tenant", "a/b", "-", ["acme"], {"id": "acme"}, "x" * 200])
async def test_a_sign_in_with_a_tenant_that_cannot_be_is_none(wrong: Any) -> None:
    fleet = Fleet()
    for path in ("/api/sessions", "/api/profiles"):
        assert (await fleet.ask(path, signed_in("admin", "root", wrong))).status == 401, wrong


@pytest.mark.parametrize("none", ["", "  "])
async def test_a_sign_in_that_says_no_tenant_is_of_none(none: str) -> None:
    fleet = Fleet()
    await fleet.ask("/api/connect", signed_in("operator", "alice", none), "POST", {})
    assert [entry["tenant_id"] for entry in _read(await fleet.ask("/api/sessions", WHO["root"]))] == [None]


async def test_the_deployment_says_which_claim_is_the_tenant() -> None:
    edge = Edge(
        registry=Registry({"s1": {"session_id": "s1", "tenant_id": "acme", "visibility": "operator"}}),
        JWT_TENANT_CLAIM="org",
    )
    by_claim = [
        bearer(signed({"sub": "bob", "roles": ["operator"], "exp": 4_102_444_800, claim: "acme"}))
        for claim in ("org", "tenant_id")
    ]
    assert [(await edge.ask("/api/sessions/s1", headers=headers))[0] for headers in by_claim] == [200, 404]
