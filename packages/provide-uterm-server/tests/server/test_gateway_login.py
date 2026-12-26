#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The three doors of an SSH gateway: who comes in, as whom, and until when."""

from __future__ import annotations

import asyncio
import base64
import hashlib
import hmac
import json
import logging
import time
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest import mock

import httpx2
import jwt
import pytest
from starlette.testclient import WebSocketDenialResponse
from starlette.websockets import WebSocketDisconnect

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.server import gateway_login, withdrawal
from provide.uterm.server.bridge.identity import Principal

from .gateway_helpers import (
    DAY,
    KEYS,
    NOW,
    PERSON_ADDRESS,
    STARTED_AT,
    Server,
    fingerprint,
    person,
    session,
)

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

ALICE = person("alice")
ROOT = person("root", "admin")
REFUSED = (401, {"detail": "authentication required"})
GIVEN = {"subject": "alice", "role": "operator", "expires_in_s": 3600}


@pytest.fixture
def server() -> Iterator[Server]:
    with Server() as running:
        yield running


def frames(ws: Any, last: str = "hello") -> list[dict[str, Any]]:
    """The control frames up to the one of type *last*."""
    decoder, seen = ControlFrameDecoder(), []
    while not seen or seen[-1]["type"] != last:
        seen += [chunk.control for chunk in decoder.feed(ws.receive_text()) if hasattr(chunk, "control")]
    return seen


def hello(ws: Any) -> dict[str, Any]:
    return frames(ws)[-1]


def close_of(ws: Any) -> tuple[int, str]:
    """How the server ends *ws*, whatever it still sends before."""
    while True:
        message = ws.receive()
        if message["type"] == "websocket.close":
            return message["code"], message["reason"]


def socket_refusal(server: Server, path: str, headers: Any) -> tuple[int, Any]:
    with pytest.raises(WebSocketDenialResponse) as refusal, server.client.websocket_connect(path, headers=headers):
        raise AssertionError("the socket opened")
    return refusal.value.status_code, refusal.value.json()


def remove(server: Server, key: str = "laptop", who: dict[str, str] = ROOT) -> None:
    assert server.client.delete(f"/api/ssh-keys/{fingerprint(key)}", headers=who).status_code == 200


def refusals(server: Server) -> list[str]:
    return [event["detail"]["reason"] for event in server.events("gateway.refused")]


# -- coming in -------------------------------------------------------------


def test_a_registered_key_is_known(server: Server) -> None:
    server.add_key(ALICE)
    server.audited.clear()
    assert server.known("laptop") is True
    # Asking is not logging in, nor using the key.
    assert server.audited == []
    assert server.client.get("/api/ssh-keys", headers=ALICE).json()[0]["last_used_at"] is None

    assert server.known("another") is False
    assert server.audited == [
        {
            "action": "gateway.refused",
            "principal": "",
            "tenant_id": None,
            "session_id": "",
            "session_tenant_id": None,
            "source_ip": "testclient",
            "detail": {
                "reason": "unknown_key",
                "gateway": "office",
                "fingerprint": fingerprint("another"),
                "address": PERSON_ADDRESS,
                "act": "key",
            },
        }
    ]


def test_the_sessions_of_a_person_are_those_they_may_open(server: Server) -> None:
    server.add_key(ALICE)
    server.audited.clear()
    answer = server.sessions()
    assert answer.status_code == 200
    assert answer.json() == {
        "subject": "alice",
        "role": "operator",
        "sessions": [
            {"session_id": "alices", "display_name": "The alices"},
            {"session_id": "operators", "display_name": "The operators"},
            {"session_id": "public", "display_name": "The public"},
        ],
    }
    assert [(event["action"], event["principal"], event["detail"]) for event in server.audited] == [
        (
            "gateway.login",
            "alice",
            {
                "role": "operator",
                "gateway": "office",
                "fingerprint": fingerprint("laptop"),
                "address": PERSON_ADDRESS,
                "act": "sessions",
            },
        )
    ]


def test_a_viewer_sees_and_opens_what_viewers_may(server: Server) -> None:
    server.add_key(person("bob", "viewer"))
    answer = server.sessions().json()
    assert (answer["role"], [row["session_id"] for row in answer["sessions"]]) == ("viewer", ["public"])
    with server.open("public") as ws:
        assert hello(ws)["role"] == "viewer"


def test_a_session_opens_as_the_person(server: Server) -> None:
    server.add_key(ALICE)
    server.audited.clear()
    server.now += 5
    with server.open("alices") as ws:
        # The owner of a session has it as such, through a gateway as well.
        assert hello(ws)["worker_id"] == "alices"
        users = frames(ws, "presence_sync")[-1]["users"]
        assert [user["user_id"] for user in users] == ["acme/alice"]
    (login,) = server.events("gateway.login")
    assert (login["principal"], login["session_id"], login["source_ip"]) == ("alice", "alices", "testclient")
    assert (login["tenant_id"], login["session_tenant_id"]) == ("acme", "acme")
    assert login["detail"]["act"] == "open"
    assert server.client.get("/api/ssh-keys", headers=ALICE).json()[0]["last_used_at"] == NOW + 5


@pytest.mark.parametrize("session_id", ["nobodys", "nosuch"])
def test_a_session_that_is_not_theirs_and_none_at_all_look_the_same(server: Server, session_id: str) -> None:
    server.add_key(ALICE)
    refused: list[object] = []
    for wanted in ("nosuch", session_id):
        try:
            with server.open(wanted) as ws:
                refused.append(close_of(ws))
        except (WebSocketDisconnect, WebSocketDenialResponse) as exc:
            refused.append((type(exc), getattr(exc, "code", None), getattr(exc, "reason", None)))
    assert refused[0] == refused[1]
    assert not server.logins._open


# -- roles and tenants -----------------------------------------------------


@pytest.mark.parametrize(("gateway", "role"), [("office", "operator"), ("branch", "admin")])
def test_an_admin_is_one_only_where_the_operator_allowed_it(server: Server, gateway: str, role: str) -> None:
    server.add_key(ROOT)
    answer = server.sessions(gateway=gateway).json()
    assert answer["role"] == role
    assert ("nobodys" in {row["session_id"] for row in answer["sessions"]}) is (role == "admin")
    with server.open("public", gateway=gateway) as ws:
        greeting = hello(ws)
        assert (greeting["role"], greeting["can_hijack"]) == (role, role == "admin")


def test_an_admin_reaches_no_other_session_through_the_one_they_opened(server: Server) -> None:
    server.add_key(ROOT)
    fan_out = encode_control_frame({"type": "fanout_send", "group_id": "g", "data": "x"})
    with server.open("public", gateway="branch") as ws:
        hello(ws)
        ws.send_text(fan_out)
        assert frames(ws, "error")[-1]["message"] == "global admin role required"
    # At the web page they may.
    with server.client.websocket_connect("/ws/browser/public/term", headers=ROOT) as ws:
        hello(ws)
        ws.send_text(fan_out)
        ws.send_text(encode_control_frame({"type": "fanout_send", "group_id": 5}))
        assert [frame["message"] for frame in frames(ws, "error") if frame["type"] == "error"] == [
            "group_id must be a string"
        ]


def test_a_ushell_is_for_admins_alone() -> None:
    with Server(sessions=[session("box", "public", connector_type="ushell")]) as server:
        server.add_key(ROOT)
        assert server.sessions(gateway="branch").json()["sessions"] != []
        assert server.sessions(gateway="office").json()["sessions"] == []


def test_a_person_is_one_of_their_own_tenant(server: Server) -> None:
    server.add_key(person("eve", "operator", "globex"))
    principal = gateway_login.GatewayLogin(*_login_parts(server)).principal
    assert principal == Principal(
        subject_id="eve",
        tenant_id="globex",
        roles=frozenset({"operator"}),
        scopes=frozenset({"*"}),
        claims={"gateway": "office", "ssh_key": fingerprint("laptop")},
        gateway="office",
    )


def _login_parts(server: Server) -> tuple[Any, Any, str]:
    seen: list[Any] = []
    opened = server.logins.opened
    with mock.patch.object(server.logins, "opened", lambda login, visit: (seen.append(login), opened(login, visit))):
        try:
            with server.open("public") as ws:
                hello(ws)
        except (WebSocketDisconnect, WebSocketDenialResponse):
            pass
    return seen[0].said, seen[0].record, seen[0].role


# -- what opens no door ----------------------------------------------------


def _with(server: Server, act: str = "sessions", **more: str) -> dict[str, str]:
    return server.make_pass(act) | more


def _forged(server: Server, **changes: Any) -> dict[str, str]:
    """A JWT with the claims of a good pass, and *changes* to how it is signed."""
    token = server.make_pass("sessions")["authorization"].split()[1]
    claims = jwt.decode(token, options={"verify_signature": False})
    signing = {
        "key": KEYS["office"]["private_pem"],
        "algorithm": "ES256",
        "headers": {"typ": "uterm-gateway+jwt"},
    } | changes
    return {"authorization": f"UtermGateway {jwt.encode(claims, **signing)}"}


def _hs256(server: Server) -> dict[str, str]:
    """Signed with the public key as if it were a shared secret, as PyJWT itself refuses to do."""
    _header, claims, _signature = server.make_pass("sessions")["authorization"].split()[1].split(".")
    header = base64.urlsafe_b64encode(b'{"alg":"HS256","typ":"uterm-gateway+jwt"}').decode().rstrip("=")
    signed = hmac.new(KEYS["office"]["public_pem"].encode(), f"{header}.{claims}".encode(), hashlib.sha256)
    signature = base64.urlsafe_b64encode(signed.digest()).decode().rstrip("=")
    return {"authorization": f"UtermGateway {header}.{claims}.{signature}"}


SPOILED: dict[str, tuple[str, Callable[[Server], Any]]] = {
    "for another door": ("door", lambda server: _with(server, "key")),
    "for another server": ("audience", lambda server: server.make_pass("sessions", audience="https://other.example")),
    "of a gateway nobody configured": ("gateway", lambda server: server.make_pass("sessions", gateway="stranger")),
    "of one gateway in another's name": (
        "signature",
        lambda server: _forged(server, key=KEYS["branch"]["private_pem"]),
    ),
    "not signed": ("malformed", lambda server: _forged(server, key=None, algorithm="none")),
    "signed with the public key": ("header", _hs256),
    "an ordinary token": ("header", lambda server: _forged(server, headers={"typ": "JWT"})),
    "beside a cookie": ("credentials", lambda server: _with(server, cookie="uterm_principal=root")),
    "beside an API key": ("credentials", lambda server: _with(server, **{"x-api-key": "whatever"})),
    "beside a bearer token": (
        "credentials",
        lambda server: [*_with(server).items(), ("authorization", "Bearer whatever")],
    ),
    "joined with a bearer token": (
        "malformed",
        lambda server: {"authorization": "Bearer whatever, " + _with(server)["authorization"]},
    ),
    "expired": ("expired", lambda server: server.make_pass("sessions", now=NOW - 3600)),
    "nothing": ("malformed", lambda _server: {"authorization": "UtermGateway"}),
}


@pytest.mark.parametrize("spoiled", SPOILED)
def test_a_spoiled_pass_opens_nothing_even_for_an_admin(server: Server, spoiled: str) -> None:
    reason, make = SPOILED[spoiled]
    server.add_key(ALICE)
    headers = make(server)
    # What a proxy would say about the caller does not count beside a pass.
    everything: Any = httpx2.Headers([*(headers.items() if isinstance(headers, dict) else headers), *ROOT.items()])
    answer = server.client.get("/api/gateway/sessions", headers=everything)
    assert (answer.status_code, answer.json()) == REFUSED
    assert socket_refusal(server, "/ws/browser/public/term", everything) == REFUSED
    assert refusals(server)[0] == reason
    metrics = server.app.state.uterm_metrics
    assert (metrics["auth_failures_http_total"], metrics["auth_failures_ws_total"]) == (1, 1)


def test_a_pass_is_good_once(server: Server) -> None:
    server.add_key(ALICE)
    used = server.make_pass("sessions")
    assert server.client.get("/api/gateway/sessions", headers=used).status_code == 200
    answer = server.client.get("/api/gateway/sessions", headers=used)
    assert (answer.status_code, answer.json()) == REFUSED
    assert refusals(server) == ["used"]


def test_a_server_that_has_just_started_asks_for_a_moment(server: Server) -> None:
    server.add_key(ALICE)
    early = (503, {"detail": "the server has just started: try again in a moment"})
    # Not 401: a gateway would tell somebody whose session it wants to open again that they are not let in.
    for method, act in (("GET", "sessions"), ("POST", "key")):
        answer = server.client.request(method, f"/api/gateway/{act}", headers=server.make_pass(act, now=STARTED_AT + 2))
        assert (answer.status_code, answer.json()) == early
    headers = server.make_pass("open", session_id="public", now=STARTED_AT + 2)
    assert socket_refusal(server, "/ws/browser/public/term", headers) == early
    assert refusals(server) == ["before_start"] * 3


def test_a_pass_opens_the_one_session_it_names(server: Server) -> None:
    server.add_key(ALICE)
    headers = server.make_pass("open", session_id="operators")
    assert socket_refusal(server, "/ws/browser/public/term", headers) == REFUSED
    assert refusals(server) == ["session"]


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("GET", "/api/sessions"),
        ("GET", "/api/ssh-keys"),
        ("POST", "/api/ssh-keys"),
        ("DELETE", "/api/ssh-keys/x"),
        ("GET", "/api/sessions/public"),
        ("GET", "/worker/public/hijack/x/snapshot"),
    ],
)
def test_a_pass_is_good_at_no_other_route(server: Server, method: str, path: str) -> None:
    server.add_key(ALICE)
    for act in ("key", "sessions"):
        answer = server.client.request(method, path, headers=_with(server, act) | ROOT)
        assert (answer.status_code, answer.json()) == REFUSED
    assert refusals(server) == ["no_door", "no_door"]
    # Not one word of what was not verified.
    assert server.events("gateway.refused")[0]["detail"] == {"reason": "no_door"}


@pytest.mark.parametrize("path", ["/ws/worker/public/term", "/ws/raw/public/term", "/tunnel/public"])
def test_a_pass_opens_no_other_socket(server: Server, path: str) -> None:
    server.add_key(ALICE)
    headers = server.make_pass("open", session_id="public")
    with (
        pytest.raises((WebSocketDenialResponse, WebSocketDisconnect)),
        server.client.websocket_connect(path, headers=headers),
    ):
        raise AssertionError("the socket opened")


def test_the_doors_know_no_other_method(server: Server) -> None:
    server.add_key(ALICE)
    for method, path in (("GET", "/api/gateway/key"), ("POST", "/api/gateway/sessions")):
        assert server.client.request(method, path, headers=server.make_pass("key")).status_code in (401, 405)


def test_a_pass_sent_as_a_bearer_token_is_none(server: Server) -> None:
    server.add_key(ALICE)
    token = server.make_pass("sessions")["authorization"].split()[1]
    for path in ("/api/gateway/sessions", "/api/sessions"):
        answer = server.client.get(path, headers={"authorization": f"Bearer {token}"})
        assert (answer.status_code, answer.json()) == REFUSED


def test_the_doors_are_for_gateways_alone(server: Server) -> None:
    for who in (ROOT, ALICE, {}):
        for method, path in (("GET", "/api/gateway/sessions"), ("POST", "/api/gateway/key")):
            answer = server.client.request(method, path, headers=who)
            assert (answer.status_code, answer.json()) == REFUSED


def test_the_shortcut_of_the_browser_tests_is_none_for_a_pass(server: Server, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("UTERM_TEST_MODE", "1")
    assert socket_refusal(server, "/ws/browser/public/term", server.make_pass("open", session_id="public")) == REFUSED


def test_a_gateway_that_asks_too_often_is_told_so(server: Server) -> None:
    server.add_key(ALICE)
    with mock.patch.object(server.logins._verifier, "_allow", lambda gateway: gateway != "office"):
        answer = server.sessions()
        assert (answer.status_code, answer.json()) == (429, {"detail": "too many requests"})
        path, headers = "/ws/browser/public/term", server.make_pass("open", session_id="public")
        assert socket_refusal(server, path, headers) == (429, {"detail": "too many requests"})
        # The other gateway is not held up by it.
        assert server.known(gateway="branch") is True
    assert refusals(server) == ["rate", "rate"]


def test_each_gateway_may_ask_a_hundred_times_a_second(server: Server) -> None:
    assert gateway_login.LOOKUPS_PER_S == 100
    allow = server.logins._verifier._allow
    assert [allow("office") for _ in range(100)] == [True] * 100
    assert sum(allow("office") for _ in range(20)) < 20
    assert allow("branch") is True


def test_a_pass_is_never_written_down(server: Server, caplog: pytest.LogCaptureFixture) -> None:
    caplog.set_level(logging.DEBUG)
    server.add_key(ALICE)
    passes = [server.make_pass("sessions"), server.make_pass("key"), server.make_pass("sessions", now=NOW - 3600)]
    for headers in passes:
        server.client.get("/api/gateway/sessions", headers=headers)
    written = caplog.text + json.dumps(server.audited)
    for headers in passes:
        for part in headers["authorization"].split()[1].split("."):
            assert part[-40:] not in written


# -- keys that open nothing any more ---------------------------------------


def _all_doors(server: Server) -> tuple[bool, int, bool]:
    path, headers = "/ws/browser/public/term", server.make_pass("open", session_id="public")
    try:
        with server.client.websocket_connect(path, headers=headers) as ws:
            opened = bool(hello(ws))
    except WebSocketDenialResponse:
        opened = False
    return server.known(), server.sessions().status_code, opened


def test_a_key_sleeps_when_its_person_stays_away(server: Server) -> None:
    server.add_key(ALICE)
    server.now = NOW + 30 * DAY - 1
    assert _all_doors(server) == (True, 200, True)
    server.now += 1
    # That it was used did not keep it awake.
    assert _all_doors(server) == (False, 401, False)
    assert refusals(server) == ["idle_key"] * 3
    assert server.events("gateway.refused")[0]["principal"] == "alice"
    assert server.client.get("/api/ssh-keys?all=true", headers=ROOT).json()[0]["refused"] == "idle_key"
    # Any page they open while signed in wakes it.
    assert server.client.get("/api/sessions", headers=ALICE).status_code == 200
    assert _all_doors(server) == (True, 200, True)


def test_the_idle_limit_is_the_configured_one() -> None:
    with Server(auth={"ssh_key_max_idle_days": 1}) as server:
        server.add_key(ALICE)
        server.now = NOW + DAY - 1
        assert server.known() is True
        server.now += 1
        assert server.known() is False


def test_a_given_key_ends_when_the_admin_said(server: Server) -> None:
    server.add_key(ROOT, **(GIVEN | {"subject": "deploy", "expires_in_s": 100 * DAY}))
    server.now = NOW + 100 * DAY - 1
    # Nobody ever signs in as a program.
    assert _all_doors(server) == (True, 200, True)
    server.now += 1
    assert _all_doors(server) == (False, 401, False)
    assert refusals(server) == ["expired_key"] * 3


def test_a_removed_key_opens_nothing(server: Server) -> None:
    server.add_key(ALICE)
    remove(server)
    assert _all_doors(server) == (False, 401, False)


# -- the role follows the person -------------------------------------------


def _role(server: Server, key: str = "laptop") -> str:
    role: str = server.sessions(key, gateway="branch").json()["role"]
    return role


def test_a_persons_key_takes_their_new_role(server: Server) -> None:
    server.add_key(ALICE)
    for role in ("viewer", "admin", "operator"):
        server.client.get("/api/sessions", headers=person("alice", role))
        assert _role(server) == role


def test_a_given_key_is_only_ever_lowered(server: Server) -> None:
    server.add_key(ROOT, **GIVEN)
    server.client.get("/api/sessions", headers=person("alice", "admin"))
    assert _role(server) == "operator"
    server.client.get("/api/sessions", headers=person("alice", "viewer"))
    assert _role(server) == "viewer"
    server.client.get("/api/sessions", headers=person("alice", "admin"))
    assert _role(server) == "viewer"


@pytest.mark.parametrize(
    "who",
    [
        person("alice", "admin", "globex"),
        person("alice", "admin", None),
        person("alicea", "admin"),
        person("alice", "admin") | {"x-api-key": "whatever"},
        person("share:alice:x", "admin"),
    ],
    ids=["elsewhere", "of no tenant", "somebody else", "an API key", "a share link"],
)
def test_nobody_else_changes_the_role(server: Server, who: dict[str, str]) -> None:
    server.add_key(ALICE)
    server.now = NOW + 30 * DAY
    server.client.get("/api/sessions", headers=who)
    assert server.known() is False
    server.now = NOW
    assert _role(server) == "operator"


def test_opening_a_socket_is_signing_in_too(server: Server) -> None:
    server.add_key(ALICE)
    with server.client.websocket_connect("/ws/browser/public/term", headers=person("alice", "viewer")) as ws:
        hello(ws)
    assert _role(server) == "viewer"


def test_a_request_goes_on_when_the_keys_cannot_be_reached(server: Server) -> None:
    server.add_key(ALICE)
    with (
        mock.patch.object(server.logins.keys, "signed_in", side_effect=RuntimeError("disk")),
        mock.patch("provide.uterm.server.app.gateways.logger") as logger,
    ):
        assert server.client.get("/api/sessions", headers=person("alice", "viewer")).status_code == 200
    logger.error.assert_called_once_with("ssh_keys_sign_in_failed", exc_info=True)
    assert _role(server) == "operator"


# -- the end of a connection -----------------------------------------------


def test_removing_a_key_ends_its_connections_at_once(server: Server) -> None:
    server.add_key(ALICE)
    server.add_key(ALICE, "other")
    with (
        mock.patch.object(gateway_login, "RECHECK_EVERY_S", 3600),
        server.open("public") as ended,
        server.open("public", "other") as kept,
    ):
        hello(ended)
        hello(kept)
        server.audited.clear()
        remove(server)
        assert close_of(ended) == (4403, "this SSH key was removed")
        # An operator does not get a lease, but they do get an answer.
        kept.send_text(encode_control_frame({"type": "hijack_request"}))
        assert frames(kept, "error")
        assert {login.record.name for login in server.logins._open} == {"other"}
    assert [(event["action"], event["principal"]) for event in server.audited] == [
        ("ssh_key.remove", "root"),
        ("gateway.closed", "alice"),
    ]
    closed = server.audited[1]
    assert (closed["session_id"], closed["source_ip"]) == ("public", "")
    assert closed["detail"] == {
        "reason": "unknown_key",
        "gateway": "office",
        "fingerprint": fingerprint("laptop"),
        "address": PERSON_ADDRESS,
        "act": "open",
    }


def _expire(server: Server) -> None:
    server.now = NOW + 3600


def _idle(server: Server) -> None:
    server.now = NOW + 30 * DAY


def _demote(server: Server) -> None:
    server.client.get("/api/sessions", headers=person("alice", "viewer"))


def _promote(server: Server) -> None:
    server.client.get("/api/sessions", headers=person("alice", "admin"))


def _hand_over(server: Server) -> None:
    with mock.patch.object(server.logins, "recheck", mock.AsyncMock(return_value=0)):
        remove(server)
        assert server.add_key(person("bob")).status_code == 200


@pytest.mark.parametrize(
    ("given", "gateway", "happens", "reason"),
    [
        (GIVEN, "office", _expire, "this SSH key has expired"),
        ({}, "office", _idle, "sign in to the web page to use this SSH key again"),
        ({}, "office", _demote, "your role has changed: connect again"),
        ({}, "branch", _promote, "your role has changed: connect again"),
        ({}, "office", _hand_over, "this SSH key was removed"),
    ],
    ids=["expired", "idle", "demoted", "promoted", "somebody else's now"],
)
def test_a_connection_ends_with_what_let_it_in(
    server: Server, given: dict[str, Any], gateway: str, happens: Callable[[Server], None], reason: str
) -> None:
    server.add_key(ROOT if given else ALICE, **given)
    with server.open("public", gateway=gateway) as ws:
        hello(ws)
        happens(server)
        assert close_of(ws) == (4403, reason)
    assert len(server.events("gateway.closed")) == 1


def test_a_role_that_the_gateway_caps_anyway_ends_nothing(server: Server) -> None:
    server.add_key(ALICE)
    with server.open("public") as ws:
        hello(ws)
        _promote(server)
        assert server.client.portal.call(server.logins.recheck) == 0
    assert server.events("gateway.closed") == []


def test_a_lease_ends_with_the_key(server: Server) -> None:
    from .gateway_helpers import WORKER_TOKEN

    server.add_key(ROOT)
    worker = server.client.websocket_connect(
        "/ws/worker/public/term", headers={"authorization": f"Bearer {WORKER_TOKEN}"}
    )
    with worker, server.open("public", gateway="branch") as ws:
        hello(ws)
        ws.send_text(encode_control_frame({"type": "hijack_request"}))
        while not frames(ws, "hijack_state")[-1]["hijacked"]:
            pass
        remove(server)
        assert close_of(ws)[0] == 4403
        hub = server.app.state.uterm_hub
        assert server.client.portal.call(hub.check_still_hijacked, "public") is False
        assert not hub.registry.get("public").browsers


def test_what_a_removed_key_still_sends_is_not_read(server: Server) -> None:
    server.add_key(ALICE)
    with server.open("public") as ws:
        hello(ws)
        remove(server)
        with mock.patch("provide.uterm.server.bridge.routes.websockets_browser.handle_browser_message") as handled:
            ws.send_text(encode_control_frame({"type": "input", "data": "rm -rf ~\r"}))
            assert close_of(ws)[0] == 4403
        handled.assert_not_called()


def test_a_fault_while_looking_again_is_not_the_end_of_it(server: Server) -> None:
    server.add_key(ALICE)
    with (
        mock.patch.object(gateway_login, "RECHECK_EVERY_S", 0.01),
        mock.patch.object(gateway_login, "logger") as logger,
        server.open("public") as ws,
    ):
        hello(ws)
        with mock.patch.object(server.logins.keys, "look_up_all", side_effect=RuntimeError("disk")):
            server.now = NOW + 30 * DAY
            while not logger.error.called:
                time.sleep(0.01)
        logger.error.assert_called_with("gateway_recheck_failed again_in_s=%s", 1.0, exc_info=True)
        assert close_of(ws)[0] == 4403


def _recheck_for(server: Server, *away_for: float) -> list[float]:
    """Look the keys up by a clock of this test, with outages of so many seconds, a minute apart; the pauses."""
    now, waited, look_up = 0.0, [], server.logins.keys.look_up_all
    begins = [sum(away_for[:number]) + 60 * number for number in range(len(away_for) + 1)]

    async def sleep(pause: float) -> None:
        nonlocal now
        waited.append(pause)
        now += pause
        if now >= begins[-1]:
            raise asyncio.CancelledError

    async def answer(fingerprints: Any) -> Any:
        if any(begin <= now < begin + away for begin, away in zip(begins, away_for, strict=False)):
            raise RuntimeError("disk")
        return await look_up(fingerprints)

    async def recheck() -> None:
        with pytest.raises(asyncio.CancelledError):
            await server.logins.keep_rechecking()

    with (
        mock.patch.object(gateway_login, "asyncio", SimpleNamespace(sleep=sleep)),
        mock.patch.object(gateway_login, "Patience", lambda: withdrawal.Patience(lambda: now)),
        mock.patch.object(server.logins.keys, "look_up_all", answer),
    ):
        server.client.portal.call(recheck)
    return waited


def _answers(ws: Any) -> bool:
    ws.send_text(encode_control_frame({"type": "ping"}))
    while "pong" not in ws.receive_text():
        pass
    return True


def test_keys_that_cannot_be_looked_up_have_not_ended_but_not_for_ever(server: Server) -> None:
    server.add_key(ALICE)
    with server.open("public") as ws:
        hello(ws)
        # Five minutes from the first look without an answer.
        assert _recheck_for(server, 400)[:11] == [0.5, 1, 2, 4, 8, 16, 32, 60, 60, 60, 57]
        assert close_of(ws) == (4403, "this SSH key cannot be checked at the moment")
    assert [event["detail"]["reason"] for event in server.events("gateway.closed")] == ["unchecked"]


def test_an_outage_that_passes_closes_nothing(server: Server) -> None:
    server.add_key(ALICE)
    with server.open("public") as ws:
        hello(ws)
        # Together longer than what is borne at once: each has five minutes of its own.
        _recheck_for(server, 200, 200, 200)
        assert _answers(ws)
        # And a key that has ended meanwhile has ended.
        server.now = NOW + 30 * DAY
        _recheck_for(server, 200)
        assert close_of(ws) == (4403, "sign in to the web page to use this SSH key again")


def test_a_person_who_is_gone_need_not_be_told(server: Server) -> None:
    server.add_key(ALICE)
    with server.open("public") as ws:
        hello(ws)
    assert not server.logins._open
    remove(server)
    assert server.events("gateway.closed") == []


# -- who else is asked -----------------------------------------------------


async def test_an_identity_provider_is_never_shown_a_pass() -> None:
    """Each keystroke is judged anew, but a pass is good once."""
    from provide.uterm.server.bridge.hub.core import TermHub

    provider = mock.AsyncMock()
    hub = TermHub(identity_provider=provider)
    through = Principal(subject_id="alice", gateway="office")
    ws: Any = SimpleNamespace(state=SimpleNamespace(uterm_principal=through))
    assert (await hub.prepare_policy_context(ws, "public")).client_id == "alice"
    provider.resolve_principal.assert_not_called()


def test_the_page_of_sessions_is_in_the_order_of_their_ids() -> None:
    with Server(sessions=[session(name, "public") for name in ("b", "a-2", "Z", "a_1", "a10")]) as server:
        server.add_key(ALICE)
        ids = [row["session_id"] for row in server.sessions().json()["sessions"]]
        assert ids == ["Z", "a-2", "a10", "a_1", "b"]
