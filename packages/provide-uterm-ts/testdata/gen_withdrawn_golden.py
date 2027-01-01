#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what is open when a right is withdrawn.

Whatever is open is judged again when something changes that it rests on, when that
expires, and by the clock. The rules are in ``docs/security-considerations.md``.

* ``every_s``: how often it is judged by the clock. ``patience``: what happens when the
  one who is asked gives no answer. ``at`` is when it was asked, in seconds; ``again_in_s``
  is how long to wait before asking again, or null when that was enough and everything
  that waits for the answer ends as ``unanswered``.
* ``ends``: the ``code`` and ``reason`` a socket is closed with, and the ``event`` that an
  event stream sends last, for each way to end.
* ``opened``: who is let in to one of the ``sessions``, of all who try. The ``door`` is
  ``terminal``, ``console``, ``reader`` for an event stream or a request that waits, or
  ``lease``; ``who`` is one of the ``people`` and ``link`` the kind they had. With it the
  ``role`` at a terminal and whether they ``only_watch``, which is what they are judged by.
* ``judged``: who of them has to go after one of the ``changes``; whoever is not listed in
  ``ended`` stays. ``as`` is one of the ``ends``, and ``status`` and ``detail`` are what a
  request gets that is still waiting. The links, the API key and the sign-in of everybody who
  has a name have an expiry of their own that is still to come unless the change says otherwise.
* ``sign_ins``: until when the sign-in with a JWT is good that has this ``exp``, on a server
  with this ``clock_skew_seconds``, in seconds since 1970: at ``good_until`` it is over, both
  for whoever comes and for what is open. Null is never.
* ``engine``: the same with a policy engine, which says yes to everything when somebody is
  let in and then gives these ``answers`` by action, and ``otherwise`` to the rest. Null is
  no answer. ``end`` is null if it stays, and ``no answer`` if it has to be asked again.
  The session is the one ``of the operators``.
* ``agents``: what becomes of the socket of a tunnel's agent. ``came_with`` is the token it
  opened ``/tunnel/{id}`` with: that of the ``tunnel``, or the one of ``every worker``, which
  nothing here ends. ``tokens`` is what the tunnel has then, with the seconds until they end;
  null is a tunnel whose tokens were revoked. ``let_in`` is whether the same token opens
  another socket at that moment, and ``as`` how the open one ends, null if it stays: that a
  token expires ends no agent. A token may be ``issued_to`` one address; the agent comes
  from ``192.0.2.7``.
* ``forgotten``: whether the server may forget the tokens of a tunnel that expire in so many
  seconds, with an agent there that came with the ``tunnel``'s own token, with that of
  ``every worker``, or none. Those that a connected agent came with are kept, for it ends
  when they are revoked, however late.
* ``newer_sign_ins``: whether a lease that was taken over HTTP with the sign-in ``before`` is
  carried over by a ``newer`` one that uses it. ``good_until`` null is an end nobody knows.
* ``leases``: what that comes to on a server that takes JWTs: one lease, step after step, on
  the session s1 of alice in the tenant acme, which has a console. ``how`` is the end of the
  request's path, sent with a body that is accepted, or for the console's click with one that
  names no button. ``ends_in_s`` is the end of the sign-in ``by`` which it is used, counted
  from the beginning, and ``lasts_s`` when the lease ends after that if nothing uses it with
  a newer one; null is a lease that has ended.
* ``scenarios``: what one server does, step after step, with the ``sessions`` of ``wire``.
  A step is a request by a ``person`` with a ``link``, and has the ``status`` of its answer.
  What is named by ``keep`` stays open or waits. ``ended`` is what ended after the step, by
  name: a socket with ``code`` and ``reason``, a request with ``status`` and ``detail``, a
  stream with its last ``event``; a lease only ends. ``worker`` are the actions that the
  worker of the session was told.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_withdrawn_golden.py
"""

from __future__ import annotations

import asyncio
import json
import math
import threading
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

import jwt
from _withdrawn_sign_ins import JWT_KEY, NOW, forgotten, leases, newer_sign_ins
from starlette.testclient import TestClient

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, encode_control_frame
from provide.uterm.server import _http, withdrawal
from provide.uterm.server.api_keys import ApiKeyStore
from provide.uterm.server.app import create_server_app
from provide.uterm.server.app.factory_tunnel_auth import with_link
from provide.uterm.server.app.open_doors import last_event
from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.models import AuthConfig, SessionDefinition
from provide.uterm.server.policy import SessionPolicyResolver
from provide.uterm.server.withdrawal import (
    CHANGED,
    LINK_ENDED,
    SIGNED_OUT,
    TUNNEL_ENDED,
    UNANSWERED,
    End,
    NoAnswerError,
    Patience,
    Visit,
)
from provide.uterm.server.withdrawal_judge import AGENT, AGENT_TOKEN, SessionJudge
from provide.uterm.tunnel.fastapi_routes import _is_the_tunnels_agent
from provide.uterm.tunnel.token_hash import hash_token

OUT = Path(__file__).resolve().parent / "withdrawn_golden.json"

NAMES = {
    LINK_ENDED.reason: "link",
    CHANGED.reason: "changed",
    UNANSWERED.reason: "unanswered",
    SIGNED_OUT.reason: "signed out",
    TUNNEL_ENDED.reason: "tunnel",
}


def ends() -> dict[str, Any]:
    # An agent has no event stream.
    return {
        NAMES[end.reason]: {"code": end.code, "reason": end.reason}
        | ({} if end is TUNNEL_ENDED else {"event": json.loads(last_event(end)[6:])})
        for end in (LINK_ENDED, CHANGED, UNANSWERED, SIGNED_OUT, TUNNEL_ENDED)
    }


# -- without an answer ---------------------------------------------------------------


def patience_case(name: str, *asked: float | str) -> dict[str, Any]:
    """*asked* are the times at which there was no answer; ``"answered"`` is one."""
    now = 0.0
    patience = Patience(lambda: now)
    steps: list[dict[str, Any]] = []
    for when in asked:
        if isinstance(when, str):
            patience.answered()
            steps.append({"answered": True})
        else:
            now = when
            steps.append({"at": when, "again_in_s": patience.pause()})
    return {"name": name, "steps": steps}


def patience() -> list[dict[str, Any]]:
    return [
        patience_case("silence", 0, 1, 3, 7, 15, 31, 63, 123, 183, 243, 300),
        patience_case("an answer lets it begin anew", 0, 1, 3, "answered", 7, 8),
        patience_case("asking takes time as well", 0, 299.5, 300),
        patience_case("just before the end, and just after", 10, 309.75, 310.25),
        patience_case("what was enough stays enough", 0, 300, 301),
        patience_case("answered after it was enough", 0, 300, "answered", 301, 302),
    ]


# -- judging ---------------------------------------------------------------------------

#: What refuses a token that has ended: here it is asked about long after.
NO_EXPIRY = "jwt.PyJWT._validate_exp"


def person(subject: str, role: str = "operator", tenant: str | None = "acme") -> dict[str, Any]:
    return {"subject": subject, "role": role, "tenant": tenant}


PEOPLE: dict[str, dict[str, Any]] = {
    # Somebody who has nothing but a link.
    "nobody": person("anonymous", "viewer", None),
    "alice": person("alice"),
    "bob": person("bob"),
    "carol, who only views": person("carol", "viewer"),
    "an admin of the tenant": person("boss", "admin"),
    "the system's admin": person("root", "admin", None),
    "alice of another tenant": person("alice", tenant="globex"),
    "a guest whose token is old": person("share:s1:old", "viewer", None) | {"iat": NOW - 1000},
    "a guest whose token is new": person("share:s1:new", "viewer", None) | {"iat": NOW + 1000},
    "an API key": person("apikey", "admin"),
}
SESSIONS: dict[str, dict[str, Any]] = {
    "public": {"owner": "alice", "tenant_id": "acme", "visibility": "public"},
    "of the operators": {"owner": "alice", "tenant_id": "acme", "visibility": "operator"},
    "private": {"owner": "alice", "tenant_id": "acme", "visibility": "private"},
    "a viewer's own": {"owner": "carol", "tenant_id": "acme", "visibility": "public"},
    "of no tenant": {"owner": "alice", "tenant_id": None, "visibility": "operator"},
}
CHANGES: dict[str, dict[str, Any]] = {
    "nothing": {},
    "made private": {"session": {"visibility": "private"}},
    "shown to operators": {"session": {"visibility": "operator"}},
    "given to bob": {"session": {"owner": "bob"}},
    "moved to another tenant": {"session": {"tenant_id": "globex"}},
    "the links are revoked": {"links": "revoked"},
    "the links are rotated": {"links": "rotated"},
    "the links expire": {"links": "expired"},
    "revoked and made private": {"links": "revoked", "session": {"visibility": "private"}},
    "the API key is revoked": {"api_key": "revoked"},
    "the API key expires": {"api_key": "expired"},
    "the viewers are revoked": {"viewers": "revoked"},
    "the session is deleted": {"deleted": True},
    "deleted with its links": {"deleted": True, "links": "revoked"},
    "the sign-in ends": {"sign_in": "expired"},
    "the sign-in and the links end": {"sign_in": "expired", "links": "expired"},
    "the sign-in ends after the viewers are revoked": {"viewers": "revoked", "sign_in": "expired"},
    "the sign-in ends after the session is deleted": {"deleted": True, "sign_in": "expired"},
}
LINKS = {
    "watch": Principal(
        "share:s1:viewer", roles=frozenset({"viewer"}), scopes=frozenset({"session.read"}), tunnel_share=True
    ),
    "drive": Principal(
        "share:s1:operator", roles=frozenset({"admin"}), scopes=frozenset({"*"}), admin_session_scope="s1"
    ),
}


class World:
    """One session, its links and an API key, as somebody finds them who comes."""

    def __init__(self, session: str, provider: Any = None) -> None:
        self.session: SessionDefinition | None = SessionDefinition(session_id="s1", **SESSIONS[session])
        self.tokens: dict[str, dict[str, Any]] = {
            "s1": {f"{kind}_token_hash": hash_token(kind) for kind in ("share", "control")} | {"expires_at": NOW + 60}
        }
        self.keys = ApiKeyStore()
        _raw, self.key = self.keys.create_for_tenant("acme", "k", scopes=frozenset({"admin"}))
        self.key.expires_at = NOW + 60
        self.authz = AuthorizationService(provider) if provider else AuthorizationService()
        self.policy = SessionPolicyResolver(AuthConfig(), self.authz)
        self.now = NOW
        self.sign_in: Principal | None = None
        self.judge = SessionJudge(
            self.policy,
            definition=lambda _session_id: self.session,
            tunnel_tokens=self.tokens,
            api_keys=self.keys,
            clock=lambda: self.now,
        )

    def principal(self, who: str) -> Principal:
        said = PEOPLE[who]
        subject = f"apikey:{self.key.key_id}" if said["subject"] == "apikey" else said["subject"]
        return Principal(
            subject,
            tenant_id=said["tenant"],
            roles=frozenset({said["role"]}),
            scopes=frozenset({"*"}),
            claims={"iat": said["iat"]} if "iat" in said else {},
            signed_in_until=None if said["subject"] in ("anonymous", "apikey") else NOW + 60,
        )

    async def let_in(self, door: str, who: str, link: str | None) -> Visit | None:
        principal = self.principal(who)
        state: dict[str, Any] = {}
        if link is not None:
            principal = with_link(principal, LINKS[link])
            state["uterm_share_token"] = "share" if link == "watch" else "control"
        elif who == "nobody":
            # A server that asks for a sign-in knows nobody without a name.
            return None
        state["uterm_principal"] = principal
        assert self.session is not None
        if door == "terminal":
            may = await self.policy.browser_role(principal, self.session)
            if may is None:
                return None
            state |= {"uterm_admitted_role": may.role, "uterm_admitted_adhoc": False}
            state["uterm_only_watches"] = may.only_watches
        elif door == "reader":
            state["uterm_only_watches"] = not await self.authz.reaches(principal, self.session)
        self.sign_in = principal
        visit = Visit("s1", door, state)
        return visit if await self.judge.judge(visit) is None else None

    def change(self, change: dict[str, Any]) -> None:
        links = change.get("links")
        if links == "revoked":
            self.tokens.clear()
        elif links == "rotated":
            self.tokens["s1"] |= {"share_token_hash": hash_token("a"), "control_token_hash": hash_token("b")}
        elif links == "expired":
            self.tokens["s1"]["expires_at"] = self.now
        if change.get("api_key") == "revoked":
            self.keys.revoke(self.key.key_id)
        elif change.get("api_key") == "expired":
            self.key.expires_at = self.now
        if "sign_in" in change and self.sign_in is not None and self.sign_in.signed_in_until is not None:
            self.sign_in.signed_in_until = self.now
        if "viewers" in change:
            self.authz.revoke_share_viewers("s1", now=self.now)
        if change.get("deleted"):
            self.session = None
        for name, value in change.get("session", {}).items():
            setattr(self.session, name, value)


def said(end: End | None) -> dict[str, Any] | None:
    if end is None:
        return None
    name = NAMES[end.reason]
    assert end.code == {"link": 4410, "signed out": 4401}.get(name, 4403)
    return {"as": name, "status": end.status, "detail": end.detail}


def as_opened(visit: Visit, who: str, link: str | None) -> dict[str, Any]:
    opened: dict[str, Any] = {"door": visit.door, "who": who, "link": link}
    if visit.door == "terminal":
        opened["role"] = visit.state["uterm_admitted_role"]
    if "uterm_only_watches" in visit.state:
        opened["only_watch"] = visit.state["uterm_only_watches"]
    return opened


async def opened() -> list[dict[str, Any]]:
    """Who is let in, each with a number."""
    rows: list[dict[str, Any]] = []
    for session in SESSIONS:
        for door in ("terminal", "console", "reader", "lease"):
            for who in PEOPLE:
                for link in (None, *LINKS):
                    visit = await World(session).let_in(door, who, link)
                    if visit is not None:
                        rows.append({"id": len(rows), "session": session} | as_opened(visit, who, link))
    return rows


async def judged(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    every = []
    for session in SESSIONS:
        for name, change in CHANGES.items():
            ended = []
            for row in rows:
                if row["session"] != session:
                    continue
                world = World(session)
                visit = await world.let_in(row["door"], row["who"], row["link"])
                assert visit is not None
                world.change(change)
                end = said(await world.judge.judge(visit))
                if end is not None:
                    ended.append({"id": row["id"]} | end)
            every.append({"session": session, "change": name, "ended": ended})
    return every


def sign_ins() -> list[dict[str, Any]]:
    rows = []
    for exp, skew in ((NOW, 0), (NOW, 15), (NOW, 300), (NOW, -5), (NOW + 0.9, 15), (2**53, 0), (2**63, 15)):
        auth = AuthConfig(
            mode="jwt",
            jwt_public_key_pem=JWT_KEY,
            jwt_algorithms=["HS256"],
            jwt_issuer="i",
            jwt_audience="a",
            clock_skew_seconds=skew,
        )
        token = jwt.encode({"sub": "alice", "iss": "i", "aud": "a", "exp": exp}, JWT_KEY, algorithm="HS256")
        with mock.patch(NO_EXPIRY):
            until = LocalIdentityProvider(auth)._principal_from_jwt_token(token).signed_in_until
        assert until is not None
        # Anything as far off as this is never; no two languages agree on what comes after it.
        rows.append({"exp": exp, "clock_skew_seconds": skew, "good_until": None if until >= 2**53 else until})
    return rows


async def agents() -> list[dict[str, Any]]:
    changes: tuple[tuple[str, dict[str, Any] | None], ...] = (
        ("nothing", {"worker": "run"}),
        ("it has an end", {"worker": "run", "expires_in_s": 60}),
        ("it ends", {"worker": "run", "expires_in_s": 0}),
        ("it ended a while ago", {"worker": "run", "expires_in_s": -60}),
        ("the tokens are revoked", None),
        ("the tokens are rotated", {"worker": "another", "expires_in_s": 60}),
        ("it was bound to the agent's address", {"worker": "run", "issued_to": "192.0.2.7"}),
        ("it was bound to another address", {"worker": "run", "issued_to": "192.0.2.8"}),
    )
    rows = []
    for came_with, own in (("tunnel", True), ("every worker", False)):
        for name, tokens in changes:
            world, kept = World("private"), tokens or {}
            world.tokens["s1"] = {"worker_token_hash": hash_token(kept.get("worker", "none"))}
            if "expires_in_s" in kept:
                world.tokens["s1"]["expires_at"] = NOW + kept["expires_in_s"]
            if "issued_to" in kept:
                world.tokens["s1"]["issued_ip"] = kept["issued_to"]
            state: dict[str, Any] = {"uterm_principal": Principal("worker")} | ({AGENT_TOKEN: "run"} if own else {})
            agent = Visit("s1", AGENT, state)
            assert world.judge.let_in(agent) is own
            end = await world.judge.judge(agent) if own else None
            socket: Any = SimpleNamespace(client=SimpleNamespace(host="192.0.2.7"))
            with mock.patch("provide.uterm.tunnel.fastapi_routes.time.time", return_value=NOW):
                let_in = not own or _is_the_tunnels_agent(socket, "run", world.tokens["s1"])
            row = {
                "came_with": came_with,
                "change": name,
                "tokens": tokens,
                "let_in": let_in,
                "as": None if end is None else NAMES[end.reason],
            }
            assert not own or world.judge.good_for_s(agent) == math.inf
            rows.append(row)
    return rows


class Engine(WebhookAuthorizationProvider):
    """Says yes to everything until told otherwise."""

    def __init__(self) -> None:
        super().__init__("https://policy.invalid/")
        self.answers: dict[str, Any] = {}
        self.otherwise: Any = {"allow": True, "role": "operator"}

    async def _post(self, body: bytes) -> _http.Answer:
        answer = self.answers.get(json.loads(body)["action"], self.otherwise)
        if answer is None:
            raise OSError("away")
        return _http.Answer(200, json.dumps(answer).encode())


async def engine() -> list[dict[str, Any]]:
    yes, no = {"allow": True, "role": "operator"}, {"allow": False}
    everything: list[tuple[dict[str, Any], Any]] = [
        ({}, yes),
        ({}, no),
        ({}, None),
        ({"resolve_role": {"role": "viewer"}}, yes),
        ({"resolve_role": {"role": "admin"}}, yes),
        ({"resolve_role": {}}, yes),
        ({"resolve_role": None}, yes),
        ({"session.read": no}, yes),
        ({"session.read": None}, yes),
        ({"session.read": None}, no),
        ({"session.read": no}, None),
        ({"graphical.session.attach": no}, yes),
        ({"graphical.session.attach": None}, yes),
        ({"session.control.hijack": no}, yes),
        ({"session.control.hijack": None}, yes),
        ({"graphical.session.attach": no}, None),
        ({"admin": no}, yes),
        ({"admin": None}, yes),
    ]
    rows = []
    for change in ("nothing", "the links are revoked", "the API key is revoked", "the sign-in ends"):
        for answers, otherwise in everything:
            for door in ("terminal", "console", "reader", "lease"):
                for who, link in (("bob", None), ("bob", "drive"), ("nobody", "watch"), ("an API key", "drive")):
                    asked = Engine()
                    world = World("of the operators", asked)
                    visit = await world.let_in(door, who, link)
                    if visit is None:
                        continue
                    world.change(CHANGES[change])
                    asked.answers, asked.otherwise = answers, otherwise
                    try:
                        end: Any = said(await world.judge.judge(visit))
                    except NoAnswerError:
                        end = "no answer"
                    asked_of = {"change": change, "answers": answers, "otherwise": otherwise}
                    rows.append(asked_of | {"open": as_opened(visit, who, link), "end": end})
    return rows


# -- a server --------------------------------------------------------------------------

ALICE, BOB, BOSS = PEOPLE["alice"], PEOPLE["bob"], PEOPLE["an admin of the tenant"]
OTHER_ALICE, ROOT = PEOPLE["alice of another tenant"], PEOPLE["the system's admin"]
CAROL = PEOPLE["carol, who only views"]
WIRE = [
    {"session_id": "s1", "visibility": "operator", "owner": "alice", "tenant_id": "acme"},
    {"session_id": "s2", "visibility": "operator", "owner": "alice", "tenant_id": "acme"},
    {"session_id": "open", "visibility": "public", "owner": "alice", "tenant_id": "acme"},
    {"session_id": "carols", "visibility": "public", "owner": "carol", "tenant_id": "acme"},
]
DOORS = {
    "terminal": "/ws/browser/{}/term",
    "watch": "/api/sessions/{}/events/watch?timeout_ms=30000",
    "snapshot": "/api/sessions/{}/snapshot?wait_ms=10000",
    "stream": "/api/sessions/{}/events/stream",
}


class Scenario:
    """One server with a worker for the session s1, and what was asked of it."""

    def __init__(self, name: str) -> None:
        self.steps: list[dict[str, Any]] = []
        self.said = {"name": name, "steps": self.steps}
        self._key: dict[str, str] = {}
        config = config_from_mapping(
            {
                "auth": {
                    "mode": "header",
                    "header_mode_acknowledged": True,
                    "worker_bearer_token": "not-a-secret-only-for-this-corpus",
                    "api_keys_enabled": True,
                },
                "sessions": [
                    session | {"connector_type": "shell", "auto_start": False, "input_mode": "hijack"}
                    for session in WIRE
                ],
            }
        )
        app = create_server_app(config, api_only=True)
        app.state.uterm_tunnel_tokens["s1"] = {
            "tunnel_type": "terminal",
            "share_token_hash": hash_token("watch"),
            "control_token_hash": hash_token("drive"),
        }
        self._visits: withdrawal.Visits = app.state.uterm_visits
        self._client = TestClient(app)
        self._kept: dict[str, tuple[Visit, Any]] = {}
        self._decoder = ControlFrameDecoder()

    def __enter__(self) -> Scenario:
        self._client.__enter__()
        self._worker = self._client.websocket_connect(
            "/ws/worker/s1/term", headers={"authorization": "Bearer not-a-secret-only-for-this-corpus"}
        )
        self._worker.__enter__()
        hello = {"type": "worker_hello", "input_mode": "hijack", "protocol_version": 1, "capabilities": {}}
        self._worker.send_text(encode_control_frame(hello))
        self._told_worker()
        return self

    def __exit__(self, *exc: object) -> None:
        for name in list(self._kept):
            visit, kept = self._kept.pop(name)
            if isinstance(kept, list):
                # A request that still waits has to end some day.
                self._client.portal.call(visit.finish, CHANGED)
                kept[0].join()
            elif kept is not None:
                kept.__exit__(None, None, None)
        self._worker.__exit__(None, None, None)
        self._client.__exit__(None, None, None)

    def _headers(self, who: dict[str, Any] | str, link: str | None) -> dict[str, str]:
        if isinstance(who, str):
            headers = {"x-api-key": self._key["key"]}
        else:
            headers = {"x-uterm-principal": who["subject"], "x-uterm-role": who["role"]}
            if who["tenant"] is not None:
                headers["x-uterm-tenant"] = who["tenant"]
        return headers if link is None else headers | {"cookie": f"uterm_tunnel_s1={link}"}

    def make_key(self) -> None:
        body = {"name": "k", "scopes": ["admin"]}
        self._key = self.ask("an API key is made", BOSS, "POST", "/api/keys", body)

    def revoke_key(self) -> None:
        self.ask("the API key is revoked", BOSS, "DELETE", "/api/keys/{key_id}")

    def open(
        self, name: str, who: dict[str, Any] | str, door: str, *, session: str = "s1", link: str | None = None
    ) -> None:
        """Open something that stays open, or ask for something that takes its time."""
        path, headers, before = DOORS[door].format(session), self._headers(who, link), set(self._visits)
        step: dict[str, Any] = {"what": f"{name} comes", "person": who, "link": link, "path": path, "keep": name}
        if door == "terminal":
            socket = self._client.websocket_connect(path, headers=headers)
            socket.__enter__()
            decoder, chunks = ControlFrameDecoder(), []
            while not any(isinstance(chunk, ControlChunk) and chunk.control["type"] == "hello" for chunk in chunks):
                chunks = decoder.feed(socket.receive_text())
            step["role"] = chunks[0].control["role"]
            kept: Any = socket
        else:
            answers: list[Any] = []
            asks = threading.Thread(target=lambda: answers.append(self._client.get(path, headers=headers)), daemon=True)
            asks.start()
            kept = [asks, answers]
        while not (new := set(self._visits) - before):
            time.sleep(0.001)
        [visit] = new
        while not self._judge_lets_in(visit):
            time.sleep(0.001)
        self._kept[name] = visit, kept
        self._write(step)

    def _judge_lets_in(self, visit: Visit) -> bool:
        return self._visits._judge.let_in(visit)

    def lease(self, name: str, who: dict[str, Any], *, link: str | None = None) -> None:
        before, path = set(self._visits), "/worker/s1/hijack/acquire"
        answer = self._client.post(path, json={"owner": name}, headers=self._headers(who, link))
        step = {"what": f"{name} takes the lease", "person": who, "link": link, "method": "POST", "path": path}
        if answer.status_code == 200:
            [visit] = set(self._visits) - before
            self._kept[name] = visit, None
            step["keep"] = name
        self._write(step | {"status": answer.status_code})

    def ask(self, what: str, who: dict[str, Any], method: str, path: str, body: Any = None) -> Any:
        sent = {} if body is None else {"json": body}
        answer = self._client.request(
            method, path.format(key_id=self._key.get("key_id")), headers=self._headers(who, None), **sent
        )
        step = {"what": what, "person": who, "method": method, "path": path}
        self._write(step | ({} if body is None else {"body": body}) | {"status": answer.status_code})
        return answer.json() if answer.content else None

    def _write(self, step: dict[str, Any]) -> None:
        self.steps.append(step | {"ended": self._ended(), "worker": self._told_worker()})

    async def _settle(self) -> None:
        """Until everything that changed was judged."""
        for visit in list(self._visits):
            if visit.changed.is_set():
                await self._visits.settle(visit)

    def _ended(self) -> dict[str, Any]:
        self._client.portal.call(self._settle)
        ended = {}
        for name, (visit, kept) in list(self._kept.items()):
            if not visit.ended.is_set():
                continue
            del self._kept[name]
            if kept is None:
                ended[name] = {}
                while visit in list(self._visits):
                    time.sleep(0.001)
            elif isinstance(kept, list):
                kept[0].join()
                ended[name] = self._answered(kept[1][0])
            else:
                while (message := kept.receive())["type"] != "websocket.close":
                    pass
                ended[name] = {"code": message["code"], "reason": message["reason"]}
                kept.__exit__(None, None, None)
        return ended

    @staticmethod
    def _answered(answer: Any) -> dict[str, Any]:
        if answer.status_code == 200:
            return {"status": 200, "event": json.loads(answer.text.strip().split("\n\n")[-1].removeprefix("data: "))}
        return {"status": answer.status_code, "detail": answer.json()["detail"]}

    def _told_worker(self) -> list[str]:
        """What the worker of s1 was told to do since the last step."""
        self._client.portal.call(self._mark)
        actions = []
        while True:
            for chunk in self._decoder.feed(self._worker.receive_text()):
                if not isinstance(chunk, ControlChunk):
                    continue
                if chunk.control["type"] == "marked":
                    return actions
                if chunk.control["type"] == "control":
                    actions.append(chunk.control["action"])

    async def _mark(self) -> None:
        state = self._client.app.state.uterm_hub.registry.get("s1")
        if state is None or state.worker_ws is None:
            return
        await state.worker_ws.send_text(encode_control_frame({"type": "marked"}))


def patch(scenario: Scenario, who: dict[str, Any], session: str = "s1", **change: Any) -> None:
    words = ", ".join(f"{name} becomes {value}" for name, value in change.items())
    scenario.ask(f"{words} in {session}", who, "PATCH", f"/api/sessions/{session}", change)


def scenarios() -> list[dict[str, Any]]:
    written = []

    for how, method, path in (
        ("revoked", "DELETE", "/api/tunnels/s1/tokens"),
        ("rotated", "POST", "/api/tunnels/s1/tokens/rotate"),
    ):
        with Scenario(f"the links of a session are {how}") as it:
            it.open("one who watches", OTHER_ALICE, "terminal", link="watch")
            it.open("one who drives", OTHER_ALICE, "terminal", link="drive")
            it.open("bob with a link to watch", BOB, "terminal", link="watch")
            it.open("bob with a link to drive", BOB, "terminal", link="drive")
            it.open("alice", ALICE, "terminal")
            it.open("a stream", OTHER_ALICE, "stream", link="watch")
            it.open("one who waits", OTHER_ALICE, "watch", link="watch")
            it.open("one who waits for the screen", OTHER_ALICE, "snapshot", link="watch")
            it.open("alice's stream", ALICE, "stream")
            it.lease("a link to drive", OTHER_ALICE, link="drive")
            it.ask(f"the links are {how}", ALICE, method, path)
            it.open("bob again", BOB, "terminal", link="drive")
            it.lease("a link to drive, again", OTHER_ALICE, link="drive")
            it.lease("the admin", BOSS)
        written.append(it.said)

    with Scenario("a session is shown to others") as it:
        it.open("alice", ALICE, "terminal")
        it.open("bob", BOB, "terminal")
        it.open("the admin", BOSS, "terminal")
        it.open("one with a link", OTHER_ALICE, "terminal", link="watch")
        it.open("bob's stream", BOB, "stream")
        it.open("bob, who waits", BOB, "watch")
        it.open("bob, who waits for the screen", BOB, "snapshot")
        patch(it, ALICE, display_name="Another name")
        patch(it, ALICE, visibility="public")
        it.open("a passer-by", CAROL, "terminal")
        it.open("a passer-by of another tenant", OTHER_ALICE, "terminal", session="open")
        patch(it, ALICE, visibility="private")
        patch(it, ALICE, session="open", visibility="operator")
    written.append(it.said)

    with Scenario("a session gets another owner") as it:
        it.open("carol", CAROL, "terminal", session="carols")
        it.open("bob", BOB, "terminal", session="carols")
        patch(it, ROOT, session="carols", owner="bob")
        it.open("carol again", CAROL, "terminal", session="carols")
    written.append(it.said)

    with Scenario("an API key is revoked") as it:
        it.make_key()
        it.open("a program", "an API key", "terminal")
        it.open("a program with a link to watch", "an API key", "terminal", link="watch")
        it.open("a program with a link to drive", "an API key", "terminal", link="drive")
        it.open("a program's stream", "an API key", "stream")
        it.open("the admin who made it", BOSS, "terminal")
        it.revoke_key()
        it.open("a program with a link to watch, again", "an API key", "terminal", link="watch")
    written.append(it.said)

    with Scenario("a session is deleted, and another one gets its id") as it:
        it.open("alice", ALICE, "terminal", session="s2")
        it.open("alice's stream", ALICE, "stream", session="s2")
        it.open("bob", BOB, "terminal")
        it.ask("s2 is deleted", BOSS, "DELETE", "/api/sessions/s2")
        body = {"session_id": "s2", "connector_type": "shell", "visibility": "private", "auto_start": False}
        it.ask("another tenant makes one", person("eve", "admin", "globex"), "POST", "/api/sessions", body)
    written.append(it.said)
    return written


def main() -> None:
    who_is_in = asyncio.run(opened())
    corpus = {
        "generator": "packages/provide-uterm-ts/testdata/gen_withdrawn_golden.py",
        "every_s": withdrawal.RECHECK_EVERY_S,
        "expiry_during_check": [
            {"started_s": 100, "finished_s": 102, "expires_s": 101, "wait_s": 0},
            {"started_s": 100, "finished_s": 102, "expires_s": 102, "wait_s": 0},
            {"started_s": 100, "finished_s": 102, "expires_s": 103, "wait_s": 1},
            {"started_s": 100, "finished_s": 102, "expires_s": 100, "wait_s": 60},
            {"started_s": 100, "finished_s": 102, "expires_s": 99, "wait_s": 60},
            {"started_s": 100, "finished_s": 102, "expires_s": 200, "wait_s": 60},
        ],
        "patience": patience(),
        "ends": ends(),
        "people": PEOPLE,
        "sessions": SESSIONS,
        "changes": CHANGES,
        "opened": who_is_in,
        "judged": asyncio.run(judged(who_is_in)),
        "sign_ins": sign_ins(),
        "engine": asyncio.run(engine()),
        "agents": asyncio.run(agents()),
        "forgotten": forgotten(),
        "newer_sign_ins": newer_sign_ins(),
        "leases": leases(),
        "wire": WIRE,
        "scenarios": scenarios(),
    }
    lines = []
    for name, value in corpus.items():
        if isinstance(value, list):
            rows = ",\n".join("  " + json.dumps(row, ensure_ascii=False) for row in value)
            lines.append(f" {json.dumps(name)}: [\n{rows}\n ]")
        else:
            lines.append(f" {json.dumps(name)}: {json.dumps(value, ensure_ascii=False)}")
    OUT.write_text("{\n" + ",\n".join(lines) + "\n}\n", encoding="utf-8")
    print(f"wrote {OUT.name}")


if __name__ == "__main__":
    main()
