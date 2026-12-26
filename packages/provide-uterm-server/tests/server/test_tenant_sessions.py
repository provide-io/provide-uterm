#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Sessions belong to a tenant: every door of the server, asked by people of two tenants."""

from __future__ import annotations

import re
from collections.abc import Iterator
from typing import Any

import pytest
from starlette.routing import Mount
from starlette.testclient import TestClient, WebSocketDenialResponse
from starlette.websockets import WebSocketDisconnect

from provide.uterm.control_channel import encode_control_frame, encode_terminal_data

from .tenant_helpers import (
    ALICE,
    BOSS,
    NAMESAKE,
    NO_TENANT,
    NOWHERE,
    OTHER_BOSS,
    OUTSIDERS,
    ROOT,
    WORKER_TOKEN,
    heard,
    is_type,
    person,
    session,
    shared_server,
    worker_of,
)

_LEASE = "00000000-0000-0000-0000-000000000000"
#: What a session is watched through, whoever's it is, when it is public.
_WATCHED = {
    "/api/sessions/{session_id}",
    "/api/sessions/{session_id}/snapshot",
    "/api/sessions/{session_id}/events",
    "/api/sessions/{session_id}/events/watch",
    "/api/sessions/{session_id}/events/stream",
    "/app/session/{session_id}",
    "/app/operator/{session_id}",
    "/app/replay/{session_id}",
    "/app/inspect/{session_id}",
    "/worker/{worker_id}/hijack/{hijack_id}/snapshot",
    "/worker/{worker_id}/hijack/{hijack_id}/events",
    "/worker/{worker_id}/hijack/{hijack_id}/gui/screenshot",
}
#: The doors with a session's id that ask for something else than who somebody is.
_BY_TOKEN = {"/s/{session_id}", "/ws/worker/{worker_id}/term", "/tunnel/{worker_id}"}
_SOCKETS = {"/ws/browser/{worker_id}/term", "/worker/{worker_id}/hijack/{hijack_id}/gui/vnc"}
#: These speak of sessions that have ended.
_ENDED = {"/api/previous-sessions/{session_id}"}
_BODIES: dict[str, dict[str, Any]] = {
    "/api/sessions/{session_id}": {"display_name": "renamed"},
    "/api/sessions/{session_id}/mode": {"input_mode": "open"},
    "/api/sessions/{session_id}/annotate": {"label": "here"},
    "/api/sessions/{session_id}/webhooks": {"url": "http://127.0.0.1:9/hook"},
    "/worker/{worker_id}/input_mode": {"input_mode": "open"},
}


def _every_route(app: Any) -> Iterator[tuple[str, str]]:
    for route in app.routes:
        contexts = getattr(route, "effective_route_contexts", None)
        for one in contexts() if contexts else [route]:
            one = one if getattr(one, "path", "") else one.starlette_route
            if not isinstance(one, Mount):
                methods = getattr(one, "methods", None) or {"WS"}
                # The route behind the others, which answers 405, takes every method.
                yield from ((method, one.path) for method in sorted(methods) if "OPTIONS" not in methods)


def _doors(app: Any) -> list[tuple[str, str]]:
    """Every way in that names a session, by method and path."""
    named = re.compile(r"\{(session_id|worker_id|tunnel_id)\}")
    return sorted({(m, p) for m, p in _every_route(app) if named.search(p) and m != "HEAD"})


def _requests(app: Any) -> list[tuple[str, str]]:
    return [(m, p) for m, p in _doors(app) if p not in _BY_TOKEN | _SOCKETS | _ENDED]


def _ask(client: TestClient, method: str, path: str, session_id: str, who: dict[str, str]) -> tuple[int, str]:
    """The answer, with the session's name taken out of it."""
    url = re.sub(r"\{(session_id|worker_id|tunnel_id)\}", session_id, path)
    url = url.replace("{hijack_id}", _LEASE).replace("{webhook_id}", "hook-1")
    if path.endswith("/events/watch"):
        url += "?timeout_ms=100"
    if path.endswith("/events/stream") and session_id != NOWHERE:
        # It would never end. A socketless request for it is judged before it streams.
        client.app.state.uterm_hub._event_bus = None
    try:
        answer = client.request(method, url, headers=who, json=_BODIES.get(path, {}), follow_redirects=False)
    finally:
        client.app.state.uterm_hub._event_bus = client.bus
    return answer.status_code, answer.text.replace(session_id, "*")


@pytest.fixture
def client(tmp_path: Any) -> Iterator[TestClient]:
    with shared_server(tmp_path) as client:
        client.bus = client.app.state.uterm_hub._event_bus
        yield client


def test_every_door_is_known_here(client: TestClient) -> None:
    """A new one with a session's id in it has to be sorted in above, or is asked below."""
    doors = _doors(client.app)
    assert {path for _, path in doors} >= _WATCHED | _BY_TOKEN | _SOCKETS | _ENDED | set(_BODIES)
    assert {path for method, path in doors if method == "WS"} == _SOCKETS | (_BY_TOKEN - {"/s/{session_id}"})
    assert len(_requests(client.app)) >= 40


@pytest.mark.parametrize("who", OUTSIDERS)
@pytest.mark.parametrize("session_id", ["acmes", "acmes-operators"])
def test_what_is_of_another_tenant_is_not_there(client: TestClient, session_id: str, who: str) -> None:
    headers = OUTSIDERS[who]
    doors = _requests(client.app)
    here = {door: _ask(client, *door, session_id, headers) for door in doors}
    nowhere = {door: _ask(client, *door, NOWHERE, headers) for door in doors}
    assert here == nowhere
    assert client.get(f"/api/sessions/{session_id}", headers=ALICE).json()["display_name"] == session_id


@pytest.mark.parametrize("session_id", ["nobodys", "nobodys-operators"])
@pytest.mark.parametrize("who", [ALICE, BOSS, NAMESAKE])
def test_what_is_of_no_tenant_is_not_there_for_who_has_one(
    client: TestClient, session_id: str, who: dict[str, str]
) -> None:
    doors = _requests(client.app)
    here = {door: _ask(client, *door, session_id, who) for door in doors}
    assert here == {door: _ask(client, *door, NOWHERE, who) for door in doors}


@pytest.mark.parametrize("who", [BOSS, ROOT])
def test_the_admins_of_the_tenant_and_of_the_server_pass_every_door(client: TestClient, who: dict[str, str]) -> None:
    """Which also says that the doors above were shut for the reason they were asked about."""
    client.app.state.uterm_tunnel_tokens["acmes"] = {"tunnel_type": "terminal"}
    doors = [door for door in _requests(client.app) if door != ("DELETE", "/api/sessions/{session_id}")]
    for door in doors:
        status, text = _ask(client, *door, "acmes", who)
        assert status not in (401, 403), door
        assert "unknown session" not in text, door
    assert _ask(client, "DELETE", "/api/sessions/{session_id}", "acmes", who)[0] == 200


@pytest.mark.parametrize("who", OUTSIDERS)
def test_a_public_session_may_be_watched_and_nothing_more(client: TestClient, who: str) -> None:
    for method, path in _requests(client.app):
        status, text = _ask(client, method, path, "acmes-public", OUTSIDERS[who])
        if method == "GET" and path in _WATCHED:
            assert status != 403, path
            assert "unknown session" not in text, path
        elif path == "/api/tunnels/{tunnel_id}/tokens":
            assert status == 403, path
        else:
            assert status == 403, (method, path, status, text)
    assert client.get("/api/sessions/acmes-public", headers=ALICE).json()["display_name"] == "acmes-public"


def test_everybody_sees_their_own_in_a_list(client: TestClient) -> None:
    def listed(who: dict[str, str]) -> set[str]:
        return {one["session_id"] for one in client.get("/api/sessions", headers=who).json()}

    acmes = {"acmes", "acmes-operators", "acmes-public"}
    assert listed(ALICE) == listed(BOSS) == acmes
    assert listed(person("bob")) == acmes - {"acmes"}
    assert listed(NAMESAKE) == listed(OTHER_BOSS) == {"acmes-public"}
    assert listed(NO_TENANT) == {"acmes-public", "nobodys", "nobodys-operators"}
    assert listed(ROOT) == acmes | {"nobodys", "nobodys-operators"}


def test_a_bulk_delete_takes_what_is_of_the_tenant(client: TestClient) -> None:
    def everything(who: dict[str, str]) -> int:
        answer = client.request("DELETE", "/api/sessions", json={"filter": {}}, headers=who)
        assert answer.status_code == 200
        return answer.json()["deleted"]

    assert everything(OTHER_BOSS) == 0
    assert everything(BOSS) == 3
    assert everything(ROOT) == 2


@pytest.mark.parametrize(
    ("path", "body"),
    [
        ("/api/sessions", {"session_id": "made", "connector_type": "shell"}),
        ("/api/connect", {"connector_type": "shell"}),
        ("/api/tunnels", {}),
        ("/api/pam-events", {"event": "open", "username": "made", "tty": "pts/1"}),
    ],
)
def test_a_session_is_of_the_tenant_of_whoever_makes_it(client: TestClient, path: str, body: dict[str, Any]) -> None:
    for number, (who, tenant) in enumerate([(ALICE, "acme"), (BOSS, "acme"), (NO_TENANT, None), (ROOT, None)]):
        own = body | ({"session_id": f"made-{number}"} if "session_id" in body else {})
        own |= {"username": f"made-{number}"} if "username" in body else {}
        answer = client.post(path, json=own, headers=who)
        assert answer.status_code == 200, answer.text
        said = answer.json()
        made = client.get(f"/api/sessions/{said.get('session_id') or said['tunnel_id']}", headers=ROOT).json()
        assert made["tenant_id"] == tenant
        refused = client.post(path, json=own | {"tenant_id": "acme"}, headers=who)
        assert refused.status_code == 422
        assert refused.json() == {"detail": "tenant_id is server-assigned and cannot be supplied"}


def test_nobody_moves_a_session_to_another_tenant(client: TestClient) -> None:
    for who in (ALICE, BOSS, ROOT):
        answer = client.patch("/api/sessions/acmes", json={"tenant_id": "globex"}, headers=who)
        assert (answer.status_code, answer.json()["detail"]) == (
            422,
            "tenant_id is server-assigned and cannot be supplied",
        )
    assert client.get("/api/sessions/acmes", headers=ALICE).json()["tenant_id"] == "acme"


def test_only_the_tenants_own_login_events_end_its_login(client: TestClient) -> None:
    login = {"event": "open", "username": "alice", "tty": "pts/7"}
    opened = client.post("/api/pam-events", json=login, headers=ALICE).json()
    for who in OUTSIDERS.values():
        again = client.post("/api/pam-events", json=login, headers=who)
        assert (again.status_code, again.json()["detail"]) == (409, f"session already exists: {opened['session_id']}")
        closed = client.post("/api/pam-events", json=login | {"event": "close"}, headers=who)
        nowhere = client.post("/api/pam-events", json=login | {"event": "close", "username": "eve"}, headers=who)
        assert closed.status_code == nowhere.status_code == 200
        assert client.get(f"/api/sessions/{opened['session_id']}", headers=ALICE).status_code == 200
    assert client.post("/api/pam-events", json=login, headers=ALICE).status_code == 200
    client.post("/api/pam-events", json=login | {"event": "close"}, headers=ALICE)
    assert client.get(f"/api/sessions/{opened['session_id']}", headers=ALICE).status_code == 404


def test_a_tunnel_is_revoked_by_its_own_tenant(client: TestClient) -> None:
    tunnel_id = client.post("/api/tunnels", json={}, headers=ALICE).json()["tunnel_id"]
    tokens = client.app.state.uterm_tunnel_tokens
    for who in OUTSIDERS.values():
        answer = client.delete(f"/api/tunnels/{tunnel_id}/tokens", headers=who)
        assert (answer.status_code, answer.json()) == (200, {"ok": True, "session_id": tunnel_id})
        assert tunnel_id in tokens
        assert client.app.state.uterm_tunnel_invites
    assert client.delete(f"/api/tunnels/{tunnel_id}/tokens", headers=ALICE).status_code == 200
    assert tunnel_id not in tokens
    assert not client.app.state.uterm_tunnel_invites


@pytest.mark.parametrize(("gone", "tenant"), [(False, "acme"), (True, None)])
def test_the_record_of_a_revocation_names_the_tenant_of_the_session(
    client: TestClient, monkeypatch: pytest.MonkeyPatch, gone: bool, tenant: str | None
) -> None:
    """Of a session that has ended nobody knows any more whose it was."""
    tunnel_id = client.post("/api/tunnels", json={}, headers=ALICE).json()["tunnel_id"]
    if gone:
        assert client.delete(f"/api/sessions/{tunnel_id}", headers=BOSS).status_code == 200
    written: list[tuple[str, dict[str, Any]]] = []
    monkeypatch.setattr(
        "provide.uterm.server.routes.tunnels.audit_event", lambda action, **said: written.append((action, said))
    )
    assert client.delete(f"/api/tunnels/{tunnel_id}/tokens", headers=ALICE).status_code == 200
    [(action, said)] = written
    assert (action, said["session_id"], said["tenant_id"]) == ("tunnel.tokens.revoke", tunnel_id, "acme")
    assert said["session_tenant_id"] == tenant


# -- profiles ----------------------------------------------------------------

_PROFILE = {"name": "p", "connector_type": "ssh", "host": "192.0.2.1"}


@pytest.mark.parametrize("visibility", ["private", "shared"])
def test_a_profile_belongs_to_a_tenant(client: TestClient, visibility: str) -> None:
    made = client.post("/api/profiles", json=_PROFILE | {"visibility": visibility}, headers=ALICE).json()
    assert made["tenant_id"] == "acme"
    at = f"/api/profiles/{made['profile_id']}"
    doors = [("GET", at, {}), ("PUT", at, {"name": "mine"}), ("DELETE", at, {}), ("POST", f"{at}/connect", {})]
    for who in OUTSIDERS.values():
        assert client.get("/api/profiles", headers=who).json() == []
        for method, path, body in doors:
            here = client.request(method, path, json=body, headers=who)
            nowhere = client.request(method, path.replace(made["profile_id"], "profile-0"), json=body, headers=who)
            assert (here.status_code, here.text.replace(made["profile_id"], "profile-0")) == (404, nowhere.text)
    for who in (ALICE, BOSS, ROOT):
        assert client.get("/api/profiles", headers=who).json() == [made]
        assert client.get(at, headers=who).json() == made
    seen_by_bob = client.get("/api/profiles", headers=person("bob")).json()
    assert seen_by_bob == ([made] if visibility == "shared" else [])
    assert client.get(at, headers=person("bob")).status_code == (200 if visibility == "shared" else 403)
    assert client.delete(at, headers=person("bob")).status_code == 403
    opened = client.post(f"{at}/connect", json={}, headers=ALICE)
    assert opened.json()["tenant_id"] == "acme"
    assert client.delete(at, headers=ALICE).status_code == 200


def test_nobody_says_whose_a_profile_is(client: TestClient) -> None:
    at = f"/api/profiles/{client.post('/api/profiles', json=_PROFILE, headers=ALICE).json()['profile_id']}"
    asked = [("POST", "/api/profiles", _PROFILE), ("PUT", at, {"name": "n"}), ("POST", f"{at}/connect", {})]
    for method, path, body in asked:
        answer = client.request(method, path, json=body | {"tenant_id": "globex"}, headers=ALICE)
        assert answer.status_code == 422
        assert answer.json() == {"detail": "tenant_id is server-assigned and cannot be supplied"}


# -- sockets -----------------------------------------------------------------


@pytest.mark.parametrize("who", OUTSIDERS)
@pytest.mark.parametrize("session_id", ["acmes", "acmes-operators", NOWHERE])
def test_no_socket_opens_to_another_tenant(client: TestClient, session_id: str, who: str) -> None:
    with worker_of(client, session_id):
        with pytest.raises(WebSocketDenialResponse) as refused:
            client.websocket_connect(f"/ws/browser/{session_id}/term", headers=OUTSIDERS[who]).__enter__()
        assert (refused.value.status_code, refused.value.json()) == (403, {"detail": "insufficient privileges"})


@pytest.mark.parametrize("who", OUTSIDERS)
def test_who_watches_a_public_session_types_nothing_and_meets_nobody(client: TestClient, who: str) -> None:
    with worker_of(client, "acmes-public") as worker:
        at = "/ws/browser/acmes-public/term"
        with (
            client.websocket_connect(at, headers=person("carol")) as colleague,
            client.websocket_connect(at, headers=OUTSIDERS[who]) as watcher,
        ):
            hello = heard(colleague, is_type("hello"))[-1]
            assert (hello["role"], hello["presence_enabled"]) == ("operator", True)
            assert [user["user_id"] for user in heard(colleague, is_type("presence_sync"))[-1]["users"]] == [
                "acme/carol"
            ]
            for kind in ("presence_update", "queued_input", "control_request"):
                watcher.send_text(encode_control_frame({"type": kind, "typing": True, "keys": "x"}))
            watcher.send_text(encode_terminal_data("rm -rf\r"))
            watcher.send_text(encode_control_frame({"type": "hijack_request"}))
            refused = heard(watcher, is_type("error"))
            colleague.send_text(encode_control_frame({"type": "presence_update", "typing": True}))
            assert heard(colleague, is_type("presence_update"))[-1]["user_id"] == "acme/carol"
            colleague.send_text(encode_terminal_data("ls\r"))
            typed = heard(worker, lambda frame: "ls" in str(frame))
            worker.send_text(encode_terminal_data("a screen for everybody"))
            seen = refused + heard(watcher, lambda frame: "a screen for everybody" in str(frame))
        assert next(frame for frame in seen if is_type("hello")(frame))["role"] == "viewer"
        assert not next(frame for frame in seen if is_type("hello")(frame)).get("presence_enabled")
        assert "carol" not in str(seen)
        assert "rm -rf" not in str(typed)


def test_a_worker_nobody_described_is_of_no_tenant(tmp_path: Any) -> None:
    auth = {
        "mode": "header",
        "header_mode_acknowledged": True,
        "worker_bearer_token": WORKER_TOKEN,
        "allow_adhoc_browser_observers": True,
    }

    def role(client: TestClient, who: dict[str, str]) -> str:
        with client.websocket_connect("/ws/browser/adhoc/term", headers=who) as browser:
            return heard(browser, is_type("hello"))[-1]["role"]

    with shared_server(tmp_path, auth=auth) as client, worker_of(client, "adhoc"):
        assert role(client, ROOT) == "admin"
        assert role(client, NO_TENANT) == "operator"
        assert role(client, ALICE) == "viewer"
        assert role(client, BOSS) == "viewer"


def test_the_console_socket_is_for_the_tenant(client: TestClient) -> None:
    said = {}
    for session_id in ("acmes", NOWHERE):
        with (
            pytest.raises(WebSocketDisconnect) as closed,
            client.websocket_connect(f"/worker/{session_id}/hijack/{_LEASE}/gui/vnc", headers=OTHER_BOSS) as console,
        ):
            console.receive_bytes()
        said[session_id] = (closed.value.code, closed.value.reason)
    assert said["acmes"] == said[NOWHERE]
    assert said["acmes"][0] == 1008


# -- the hub -----------------------------------------------------------------


def test_only_its_own_admins_disconnect_a_worker(client: TestClient) -> None:
    with worker_of(client, "acmes"), worker_of(client, "adhoc"):
        for who in (ALICE, NAMESAKE):
            assert client.post("/worker/acmes/disconnect_worker", headers=who).status_code == 403
        for session_id in ("acmes", "adhoc", NOWHERE):
            answer = client.post(f"/worker/{session_id}/disconnect_worker", headers=OTHER_BOSS)
            assert (answer.status_code, answer.json()) == (404, {"detail": f"unknown session: {session_id}"})
        assert client.post("/worker/acmes/disconnect_worker", headers=BOSS).status_code == 200
        assert client.post("/worker/adhoc/disconnect_worker", headers=ROOT).status_code == 200


def test_a_lease_is_of_one_person_of_one_tenant(client: TestClient) -> None:
    """The control link lets another alice drive the session, and not end what this one holds."""
    from provide.uterm.tunnel.token_hash import hash_token

    client.app.state.uterm_tunnel_tokens["acmes"] = {"control_token_hash": hash_token("the-link")}
    admin_alice = person("alice", "admin")
    linked = NAMESAKE | {"cookie": "uterm_tunnel_acmes=the-link"}
    with worker_of(client, "acmes", "hijack"):
        lease = client.post("/worker/acmes/hijack/acquire", json={"lease_s": 60}, headers=admin_alice).json()
        at = f"/worker/acmes/hijack/{lease['hijack_id']}"
        answer = client.post(f"{at}/release", headers=linked)
        assert (answer.status_code, answer.json()) == (403, {"error": "Not the lease owner."})
        assert client.post(f"{at}/release", headers=admin_alice).status_code == 200


# -- fan-out and approvals -----------------------------------------------------


def _group(client: TestClient, who: dict[str, str], *ids: str) -> Any:
    return client.post("/api/fanout/groups", json={"name": "g", "worker_ids": list(ids)}, headers=who)


def test_a_group_holds_sessions_of_its_tenant(client: TestClient) -> None:
    for session_id in ("acmes", "acmes-operators", NOWHERE):
        answer = _group(client, OTHER_BOSS, session_id)
        assert (answer.status_code, answer.json()) == (400, {"error": f"unknown fan-out session: {session_id}"})
    answer = _group(client, OTHER_BOSS, "acmes-public")
    assert (answer.status_code, answer.json()) == (
        403,
        {"error": "forbidden: no read access to session acmes-public"},
    )
    assert _group(client, BOSS, "acmes", "acmes-public").status_code == 200
    assert _group(client, ROOT, "acmes", "nobodys").status_code == 200


def test_a_group_is_of_one_person_of_one_tenant(client: TestClient) -> None:
    group_id = _group(client, BOSS, "acmes").json()["group_id"]
    at = f"/api/fanout/groups/{group_id}"
    boss_of_none = person("boss", "admin", None)
    for who in (OTHER_BOSS, boss_of_none):
        assert client.get("/api/fanout/groups", headers=who).json() == []
        assert client.delete(at, headers=who).status_code == 404
        assert client.post(f"{at}/send", json={"data": "x"}, headers=who).status_code == 404
        assert client.post(f"{at}/grants", json={"grantee": "boss"}, headers=who).status_code == 404
    ann, other_ann = person("ann", "admin"), person("ann", "admin", "globex")
    assert client.post(f"{at}/grants", json={"grantee": "ann"}, headers=BOSS).status_code == 204
    assert [one["group_id"] for one in client.get("/api/fanout/groups", headers=ann).json()] == [group_id]
    assert client.get("/api/fanout/groups", headers=other_ann).json() == []


def test_a_member_that_may_not_be_there_is_dormant_whosever_it_is(tmp_path: Any) -> None:
    """Where groups may name what is not there yet, one of another tenant is just that, and is never sent to."""
    with shared_server(tmp_path, fanout_allow_unknown_members=True) as client:
        for session_id in ("acmes", NOWHERE):
            made = _group(client, OTHER_BOSS, session_id)
            assert made.status_code == 200
            sent = client.post(
                f"/api/fanout/groups/{made.json()['group_id']}/send", json={"data": "x"}, headers=OTHER_BOSS
            ).json()
            assert [(one["worker_id"], one["ok"]) for one in sent["results"]] == [(session_id, False)]


def _hold(client: TestClient, request_id: str, *worker_ids: str, fanout: bool = False) -> None:
    import time

    from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus

    client.app.state.uterm_hub.approval_store.add(
        ApprovalRequest(
            id=request_id,
            worker_id="" if fanout else worker_ids[0],
            submitter_id="alice",
            submitter_tenant_id="acme",
            command="reboot",
            status=ApprovalStatus.PENDING,
            created_at=time.time(),
            expires_at=time.time() + 60,
            is_fanout=fanout,
            worker_ids=worker_ids if fanout else (),
        )
    )


def test_a_held_command_is_decided_in_its_tenant(client: TestClient) -> None:
    _hold(client, "one", "acmes")
    _hold(client, "public", "acmes-public")
    _hold(client, "both", "acmes", "nobodys", fanout=True)
    _hold(client, "all", "acmes", "acmes-operators", "gone", fanout=True)
    _hold(client, "gone", "gone")

    def waiting(who: dict[str, str]) -> set[str]:
        return {one["id"] for one in client.get("/api/approvals", headers=who).json()}

    assert waiting(BOSS) == {"one", "public", "all"}
    assert waiting(OTHER_BOSS) == set()
    assert waiting(ROOT) == {"one", "public", "both", "all", "gone"}
    for request_id, verb in [(i, v) for i in ("one", "public", "nothing") for v in ("approve", "reject")]:
        answer = client.post(f"/api/approvals/{request_id}/{verb}", headers=OTHER_BOSS)
        assert (answer.status_code, answer.json()) == (404, {"detail": "Approval request not found"})
    assert client.post("/api/approvals/one/reject", headers=BOSS).status_code == 200


def test_who_watches_a_public_session_hears_of_no_held_command(client: TestClient) -> None:
    from provide.uterm.server.bridge.hub.approval_announcements import announce_hold

    _hold(client, "public", "acmes-public")
    hub = client.app.state.uterm_hub
    with worker_of(client, "acmes-public") as worker:
        at = "/ws/browser/acmes-public/term"
        with (
            client.websocket_connect(at, headers=OTHER_BOSS) as watcher,
            client.websocket_connect(at, headers=BOSS) as boss,
        ):
            assert heard(boss, is_type("approval_pending"))[-1]["command"] == "reboot"
            heard(watcher, is_type("hijack_state"))
            client.portal.call(announce_hold, hub, hub.approval_store.get("public"))
            assert heard(boss, is_type("approval_pending"))[-1]["command"] == "reboot"
            worker.send_text(encode_terminal_data("a screen for everybody"))
            seen = heard(watcher, lambda frame: "a screen for everybody" in str(frame))
        assert "approval_pending" not in str(seen)


def test_connections_are_counted_for_one_person_of_one_tenant(tmp_path: Any) -> None:
    sessions = [
        session("acmes", owner="alice", tenant_id="acme"),
        session("globexs", owner="alice", tenant_id="globex"),
    ]
    with shared_server(tmp_path, sessions=sessions, max_connections_per_principal=1) as client:
        with client.websocket_connect("/ws/browser/acmes/term", headers=ALICE) as first:
            heard(first, is_type("hello"))
            with client.websocket_connect("/ws/browser/globexs/term", headers=NAMESAKE) as other:
                heard(other, is_type("hello"))
            with (
                pytest.raises(WebSocketDisconnect),
                client.websocket_connect("/ws/browser/acmes/term", headers=ALICE) as second,
            ):
                second.receive_text()
