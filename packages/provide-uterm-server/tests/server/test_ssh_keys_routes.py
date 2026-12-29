#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who may register an SSH key, for whom, and who sees and removes it."""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, Mock, patch
from urllib.parse import quote

import pytest
from fastapi import Request

from provide.uterm.server import ssh_keys
from provide.uterm.server.routes.ssh_keys import list_ssh_keys

from .gateway_helpers import DAY, KEYS, NOW, Server, fingerprint, key_line, person

if TYPE_CHECKING:
    from collections.abc import Iterator

ALICE = person("alice")
BOB = person("bob", "viewer")
ROOT = person("root", "admin")
SYSTEM = person("root", "admin", None)
STRANGER = person("root", "admin", "globex")
# Only the line that a private key begins with.
NO_PUBLIC_KEY = "-----BEGIN PRIVATE KEY-----"  # pragma: allowlist secret
GIVEN = {"subject": "deploy", "role": "operator", "expires_in_s": 3600}


@pytest.fixture
def server() -> Iterator[Server]:
    with Server() as running:
        yield running


def _remove(server: Server, who: dict[str, str], key: str = "laptop") -> Any:
    return server.client.delete(f"/api/ssh-keys/{quote(fingerprint(key), safe='')}", headers=who)


def _list(server: Server, who: dict[str, str], *, everybody: bool = False) -> list[tuple[str, str]]:
    answer = server.client.get("/api/ssh-keys", params={"all": "true"} if everybody else {}, headers=who)
    assert answer.status_code == 200, answer.text
    return [(row["subject_id"], row["name"]) for row in answer.json()]


def test_a_person_adds_their_own_key(server: Server) -> None:
    answer = server.add_key(ALICE, name=" my laptop ")

    assert answer.status_code == 200
    expected = {
        "fingerprint": fingerprint("laptop"),
        "public_key": key_line("laptop").rsplit(" ", 1)[0],
        "key_type": "ssh-ed25519",
        "name": "my laptop",
        "subject_id": "alice",
        "tenant_id": "acme",
        "role": "operator",
        "created_at": NOW,
        "created_by": "alice",
        "last_seen_at": NOW,
        "last_used_at": None,
        "expires_at": None,
        "refused": None,
    }
    assert answer.json() == expected
    assert server.client.get("/api/ssh-keys", headers=ALICE).json() == [expected]
    assert server.audited == [
        {
            "action": "ssh_key.add",
            "principal": "alice",
            "tenant_id": "acme",
            "source_ip": "testclient",
            "detail": {
                "fingerprint": fingerprint("laptop"),
                "subject": "alice",
                "tenant_id": "acme",
                "name": "my laptop",
                "role": "operator",
                "expires_at": None,
            },
        }
    ]


def test_an_admin_gives_somebody_a_key(server: Server) -> None:
    answer = server.add_key(ROOT, **GIVEN)

    assert answer.status_code == 200
    row = answer.json()
    assert (row["subject_id"], row["tenant_id"], row["role"], row["created_by"], row["expires_at"]) == (
        "deploy",
        "acme",
        "operator",
        "root",
        NOW + 3600,
    )
    assert server.audited[0]["detail"]["expires_at"] == row["expires_at"]
    assert server.audited[0]["principal"] == "root"
    assert server.audited[0]["detail"]["subject"] == "deploy"
    assert server.audited[0]["detail"]["tenant_id"] == "acme"


@pytest.mark.parametrize("field", ["subject", "role", "expires_in_s"])
@pytest.mark.parametrize("who", [ALICE, BOB], ids=["operator", "viewer"])
def test_nobody_else_says_whose_key_it_is_or_what_it_may(server: Server, who: dict[str, str], field: str) -> None:
    answer = server.add_key(who, **{field: GIVEN[field]})
    assert (answer.status_code, answer.json()) == (403, {"detail": "admin role required"})
    # Their own name and role change nothing about that.
    assert server.add_key(BOB, subject="bob", role="viewer", expires_in_s=3600).status_code == 403
    assert _list(server, ROOT, everybody=True) == []


@pytest.mark.parametrize(
    "headers",
    [
        person("share:public:guest", "admin"),
        person("apikey:0123456789abcdef", "admin"),
        ALICE | {"x-api-key": "whatever"},
    ],
    ids=["a share link", "an API key", "an API key beside a login"],
)
def test_only_a_person_who_signed_in_adds_a_key(server: Server, headers: dict[str, str]) -> None:
    for payload in ({}, GIVEN):
        answer = server.add_key(headers, **payload)
        assert (answer.status_code, answer.json()) == (403, {"detail": "sign in yourself to add an SSH key"})


def test_nobody_adds_a_key_without_signing_in(server: Server) -> None:
    assert server.add_key({}).status_code == 401
    assert server.client.get("/api/ssh-keys").status_code == 401
    assert _remove(server, {}).status_code == 401


@pytest.mark.parametrize(
    ("payload", "detail"),
    [
        ({"public_key": None}, "public_key must be the line of a public key"),
        ({"public_key": 5}, "public_key must be the line of a public key"),
        ({"public_key": "ssh-ed25519 AAAA"}, "the public key is damaged"),
        ({"public_key": NO_PUBLIC_KEY}, "this is a private key"),
        ({"name": None}, "name must be 1 to 64 visible characters"),
        ({"name": 5}, "name must be 1 to 64 visible characters"),
        ({"name": " "}, "name must be 1 to 64 visible characters"),
        ({"name": "\x1b[2J"}, "name must be 1 to 64 visible characters"),
        ({"tenant_id": "globex"}, "only public_key, name, subject, role and expires_in_s are taken"),
        ({"created_by": "alice"}, "only public_key, name, subject, role and expires_in_s are taken"),
        ({"subject": "deploy"}, "role must be viewer, operator or admin"),
        ({"role": "admin"}, "subject must name the person or the program"),
        ({"expires_in_s": 3600}, "subject must name the person or the program"),
        *(
            (GIVEN | {"subject": subject}, "subject must name the person or the program")
            for subject in (
                "",
                " deploy",
                "de\nploy",
                "\u202edeploy",
                "\ud800",
                "a" * 257,
                "anonymous",
                "share:public:x",
                "apikey:x",
                5,
                None,
            )
        ),
        *((GIVEN | {"role": role}, "role must be") for role in ("", "Admin", "root", ["admin"], None, True)),
        *(
            (GIVEN | {"expires_in_s": seconds}, "expires_in_s must be")
            for seconds in (0, 59, 60.5, -1, 365 * DAY + 1, None, "3600", True, 1e999, [60], {})
        ),
    ],
    ids=str,
)
def test_what_a_key_needs(server: Server, payload: dict[str, Any], detail: str) -> None:
    body = {"public_key": key_line("laptop"), "name": "laptop"} | payload
    answer = server.client.post(
        "/api/ssh-keys", content=json.dumps(body), headers=ROOT | {"content-type": "application/json"}
    )
    assert answer.status_code == 422
    assert answer.json()["detail"].startswith(detail)
    assert _list(server, ROOT, everybody=True) == []


@pytest.mark.parametrize("seconds", [60, 60.0, 365 * DAY])
def test_how_long_a_given_key_may_last(server: Server, seconds: int) -> None:
    given = server.add_key(ROOT, **(GIVEN | {"expires_in_s": seconds})).json()
    assert (given["name"], given["expires_at"]) == ("laptop", NOW + seconds)


def test_the_longest_subject(server: Server) -> None:
    assert server.add_key(ROOT, **(GIVEN | {"subject": "é" * 256})).status_code == 200


def test_another_web_page_cannot_add_a_key_with_a_form(server: Server) -> None:
    body = json.dumps({"public_key": key_line("mallory"), "name": "x"})
    for kind in ("text/plain", "application/x-www-form-urlencoded"):
        answer = server.client.post("/api/ssh-keys", content=body, headers=ALICE | {"content-type": kind})
        assert answer.status_code == 422
    assert _list(server, ALICE) == []


def test_a_key_is_registered_once_and_nobody_learns_whose_it_is(server: Server) -> None:
    assert server.add_key(ALICE).status_code == 200
    answers = [server.add_key(ALICE), server.add_key(BOB), server.add_key(STRANGER), server.add_key(ROOT, **GIVEN)]
    assert {answer.status_code for answer in answers} == {409}
    assert {answer.text for answer in answers} == {'{"detail":"this key is registered already"}'}
    assert _list(server, ROOT, everybody=True) == [("alice", "laptop")]
    assert len(server.events("ssh_key.add")) == 1


def test_a_person_has_twenty_keys(server: Server) -> None:
    for number in range(20):
        assert server.add_key(ALICE, f"key{number}").status_code == 200
    answer = server.add_key(ALICE, "one more")
    assert (answer.status_code, answer.json()) == (409, {"detail": "at most 20 keys for one person"})
    # Not through an admin either, but another person has their own twenty.
    assert server.add_key(ROOT, "one more", **(GIVEN | {"subject": "alice"})).status_code == 409
    assert server.add_key(person("alice", tenant="globex"), "one more").status_code == 200


def test_a_server_has_an_end(server: Server, monkeypatch: pytest.MonkeyPatch) -> None:
    assert ssh_keys.MAX_KEYS == 100_000
    monkeypatch.setattr(ssh_keys, "MAX_KEYS", 1)
    assert server.add_key(ALICE).status_code == 200
    answer = server.add_key(BOB, "other")
    assert (answer.status_code, answer.json()) == (409, {"detail": "this server has no room for another key"})


async def test_listing_without_a_query_requests_only_the_callers_rows() -> None:
    # Exercise the callable default as well as FastAPI's query default.
    store = Mock(list_for=AsyncMock(return_value=[]))
    app = Mock()
    app.state.uterm_gateway_logins.keys = store
    request = Request({"type": "http", "app": app})
    request.state.uterm_principal = Mock()
    assert await list_ssh_keys(request) == []
    store.list_for.assert_awaited_once_with(request.state.uterm_principal, as_admin=False)


def test_who_sees_which_keys(server: Server) -> None:
    server.add_key(ALICE, "a")
    server.add_key(BOB, "b")
    server.add_key(STRANGER, "c")
    server.add_key(person("alice", tenant=None), "d")

    assert _list(server, ALICE) == [("alice", "a")]
    assert _list(server, ROOT) == []
    assert sorted(_list(server, ROOT, everybody=True)) == [("alice", "a"), ("bob", "b")]
    assert _list(server, STRANGER, everybody=True) == [("root", "c")]
    # An admin without a tenant is one of the whole server.
    assert sorted(_list(server, SYSTEM, everybody=True)) == [
        ("alice", "a"),
        ("alice", "d"),
        ("bob", "b"),
        ("root", "c"),
    ]
    assert _list(server, SYSTEM) == []
    assert server.client.get("/api/ssh-keys?all=true", headers=person("eve", tenant=None)).status_code == 403
    answer = server.client.get("/api/ssh-keys?all=true", headers=ALICE)
    assert (answer.status_code, answer.json()) == (403, {"detail": "admin role required"})


@pytest.mark.parametrize("who", [ALICE, ROOT, SYSTEM], ids=["the person", "an admin of the tenant", "a system admin"])
def test_who_removes_a_key(server: Server, who: dict[str, str]) -> None:
    server.add_key(ALICE)
    with patch.object(server.logins, "recheck", wraps=server.logins.recheck) as recheck:
        answer = _remove(server, who)
    recheck.assert_awaited_once_with([fingerprint("laptop")])
    assert (answer.status_code, answer.json()) == (200, {"ok": True, "fingerprint": fingerprint("laptop")})
    assert _list(server, ALICE) == []
    assert server.events("ssh_key.remove") == [
        {
            "action": "ssh_key.remove",
            "principal": who["x-uterm-principal"],
            "tenant_id": who.get("x-uterm-tenant"),
            "source_ip": "testclient",
            "detail": {
                "fingerprint": fingerprint("laptop"),
                "subject": "alice",
                "tenant_id": "acme",
                "name": "laptop",
            },
        }
    ]


@pytest.mark.parametrize(
    "who",
    [BOB, person("bob"), STRANGER, person("alice", tenant="globex"), person("alice", tenant=None)],
    ids=["a viewer", "an operator", "an admin elsewhere", "a namesake elsewhere", "a namesake of no tenant"],
)
def test_who_does_not_even_learn_that_there_is_a_key(server: Server, who: dict[str, str]) -> None:
    server.add_key(ALICE)
    for key in ("laptop", "never registered"):
        answer = _remove(server, who, key)
        assert (answer.status_code, answer.json()) == (404, {"detail": "unknown SSH key"})
    assert _list(server, ALICE) == [("alice", "laptop")]


def test_a_share_link_removes_nothing(server: Server) -> None:
    answer = _remove(server, person("share:public:guest"))
    assert answer.status_code == 403
    assert answer.json() == {"detail": "sign in yourself to remove an SSH key"}


def test_a_fingerprint_with_a_slash_in_it_can_be_removed(server: Server) -> None:
    name = next(name for name in map(str, range(1000)) if "/" in fingerprint(name) and "+" in fingerprint(name))
    server.add_key(ALICE, name)
    # As a script writes it, too, that does not know that a slash is to be escaped.
    assert server.client.delete(f"/api/ssh-keys/{fingerprint(name)}", headers=ALICE).status_code == 200


def test_without_a_gateway_there_is_nothing_of_it() -> None:
    with Server(auth={"gateways": []}) as server:
        assert server.logins is None
        assert server.client.get("/api/ssh-keys", headers=ALICE).status_code == 404
        assert server.add_key(ALICE).status_code == 404
        assert _remove(server, ALICE).status_code == 404
        for answer in (
            server.client.post("/api/gateway/key", headers=server.make_pass("key")),
            server.sessions(),
        ):
            assert (answer.status_code, answer.json()) == (404, {"detail": "Not Found"})


def test_the_keys_of_a_server_on_disk_are_said_to_last(tmp_path: Any) -> None:
    plane = {"backend": "sqlite", "database_url": str(tmp_path / "cp.db")}
    with Server(control_plane=plane) as server:
        server.add_key(ALICE)
        durable = server.client.get("/api/durability/capabilities", headers=ALICE).json()["durable_state"]
        assert durable == ["resume_tokens", "ssh_keys"]
    with Server(control_plane=plane) as again:
        assert _list(again, ALICE) == [("alice", "laptop")]
    with Server(control_plane=plane, auth={"gateways": []}) as without:
        durable = without.client.get("/api/durability/capabilities", headers=ALICE).json()["durable_state"]
        assert durable == ["resume_tokens"]


def test_no_answer_holds_a_gateways_key(server: Server) -> None:
    server.add_key(ALICE)
    assert KEYS["office"]["public_pem"] not in server.client.get("/api/ssh-keys", headers=ALICE).text
