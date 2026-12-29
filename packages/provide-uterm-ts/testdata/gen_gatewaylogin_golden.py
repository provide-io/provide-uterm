#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for logging in through an SSH gateway.

The design is ``docs/decisions/ard-ssh-gateway-login.md``.

* ``startup``: whether a server with this ``config`` starts, all else at its
  defaults; ``error`` is null when it does. ``moved`` is one started with ``--host`` or
  ``--port``, which puts an address together in place of the one written out. The
  gateways are those of ``gatewaypass``.
* ``sign_ins``: whether a ``principal`` is a person who signed in as themselves, who
  alone may add a key and whom their keys follow.
* ``scenarios``: what one server answers, step after step. Each begins with a server
  without keys, started at ``started_at``, with these ``sessions`` and, in ``auth``,
  gateways and idle limit. A step happens ``at`` a time and is a request, by a
  ``person`` who signed in or with these ``authorization`` headers in place of that;
  ``others`` are headers sent besides. Without a ``method`` only time passes.

  ``answer`` is ``status`` and ``body``; for ``WS`` it is the ``role`` in ``hello`` when
  the socket opens, ``refused``, the status before it opened, or ``code`` and
  ``reason`` of its close when the person may not open that session. Whatever is named by
  ``keep`` stays open; ``says`` is a control frame sent to the one that ``socket``
  names, and ``answer`` the ``error`` it gets. After each step the server looks at the keys of the open sockets
  again, and ``closed`` says which it ended and how. ``audit`` is what was written down,
  without the address of the TCP peer.
* ``terminals``: the ``columns`` and ``rows`` that an SSH client says its terminal has,
  when it asks for one and again when its window changes, and the ``taken`` size that
  the gateway goes by. ``scrolled`` is how many empty lines it writes before the first
  screen of a session, so that what it has written itself moves out of sight.
* ``environments`` counts startup variables across shells on one connection.
  ``environment_timing`` checks that a late update leaves the remaining allowance
  available for the next shell.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_gatewaylogin_golden.py
"""

from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest import mock
from urllib.parse import quote

import httpx2
from gen_gatewaypass_golden import claims, token
from starlette.testclient import TestClient, WebSocketDenialResponse

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, encode_control_frame
from provide.uterm.gateway.ssh_server import Allowance, Shell
from provide.uterm.gateway.ssh_visit import Screen
from provide.uterm.server import gateway_login
from provide.uterm.server.app import create_server_app, factory_impl
from provide.uterm.server.app.gateways import _build_gateway_logins, _validate_gateways
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.routes import ssh_keys as ssh_key_routes
from provide.uterm.server.ssh_keys import is_ordinary_sign_in

if TYPE_CHECKING:
    from provide.uterm.server.withdrawal import Visit

OUT = Path(__file__).resolve().parent / "gatewaylogin_golden.json"

KEYS = json.loads(OUT.with_name("gatewaypass_golden.json").read_text("utf-8"))["keys"]
PUBLIC = "https://uterm.example.com"
OFFICE = {"id": "office", "public_key": KEYS["office"]["public_pem"]}
ON_DISK = {"backend": "sqlite", "database_url": "sqlite:////var/lib/uterm/control.db"}


def startup_case(
    name: str,
    *,
    host: str = "127.0.0.1",
    url: str | None = PUBLIC,
    plane: dict[str, Any] | None = None,
    gateways: bool = True,
    moved: bool = False,
) -> dict[str, Any]:
    config = {
        "server": {"host": host} | ({} if url is None else {"public_base_url": url}),
        "auth": {"gateways": [OFFICE] if gateways else []},
        "control_plane": plane or {},
    }
    read = config_from_mapping(config)
    if moved:
        read.server.assume_public_base_url(read.server.public_base_url)
    try:
        _validate_gateways(read)
    except ValueError as exc:
        error: str | None = str(exc)
    else:
        error = None
    return {"name": name, "config": config, "moved": moved, "error": error}


def startup() -> list[dict[str, Any]]:
    everywhere = "0.0.0.0"
    return [
        startup_case("on loopback, in memory"),
        startup_case("everywhere, on disk", host=everywhere, plane=ON_DISK),
        startup_case("everywhere, on disk by its path", host=everywhere, plane=ON_DISK | {"database_url": "/var/lib/uterm.db"}),
        startup_case("everywhere, in memory", host=everywhere),
        *(
            startup_case(f"everywhere, in SQLite that is no file: {url}", host=everywhere, plane=ON_DISK | {"database_url": url})
            for url in (":memory:", "sqlite://", "sqlite:///:memory:")
        ),
        startup_case("on one address of its own, in memory", host="192.0.2.1"),
        startup_case("on localhost, in memory", host="LOCALHOST"),
        startup_case("no address", url=None),
        startup_case("an empty address", url=""),
        startup_case("the address it would have made up, written out", url="http://127.0.0.1:8780"),
        startup_case("an address the command line replaced", moved=True),
        startup_case("http", url="http://uterm.example.com"),
        startup_case("http to localhost", url="http://localhost:8780"),
        startup_case("http to an IPv6 loopback", url="http://[::1]:8780/"),
        startup_case("http to another loopback address", url="http://127.0.0.2:8780"),
        startup_case("an address with a path", url=f"{PUBLIC}/uterm/"),
        startup_case("an address with a user", url="https://user:secret@uterm.example.com"),
        startup_case("an address that is none", url="uterm.example.com"),
        startup_case("no gateway, nothing asked", host=everywhere, url=None, gateways=False),
    ]  # fmt: skip


NOW = 1_800_000_000
#: No pass is good in the first seconds after a start.
STARTED_AT = NOW - 60
DAY = 86_400
BRANCH = {"id": "branch", "public_key": KEYS["branch"]["public_pem"], "allow_admin": True}
SESSIONS = [
    {"session_id": "public", "display_name": "Public", "visibility": "public", "tenant_id": "acme"},
    {"session_id": "operators", "display_name": "Operators", "visibility": "operator", "tenant_id": "acme"},
    {"session_id": "alices", "display_name": "Alice's", "visibility": "private", "owner": "alice", "tenant_id": "acme"},
    {"session_id": "nobodys", "display_name": "Nobody's", "visibility": "private", "tenant_id": "acme"},
]


def key_line(name: str) -> str:
    """The line of an Ed25519 key that is the same on every run. Nobody holds its private half."""
    point = hashlib.sha256(f"uterm test key {name}".encode()).digest()
    blob = b"".join(len(part).to_bytes(4) + part for part in (b"ssh-ed25519", point))
    return f"ssh-ed25519 {base64.b64encode(blob).decode()} {name}@example"


def fingerprint(name: str) -> str:
    digest = hashlib.sha256(base64.b64decode(key_line(name).split()[1])).digest()
    return "SHA256:" + base64.b64encode(digest).decode().rstrip("=")


def person(subject: str, role: str = "operator", tenant: str | None = "acme") -> dict[str, Any]:
    return {"subject": subject, "role": role, "tenant": tenant}


ALICE = person("alice")
ROOT = person("root", "admin")
GIVEN = {"subject": "deploy", "role": "operator", "expires_in_s": 3600}


class Scenario:
    """One server, and what was asked of it."""

    def __init__(self, name: str, *, gateways: list[dict[str, Any]] | None = None, idle_days: int = 30) -> None:
        self.now = STARTED_AT
        self.steps: list[dict[str, Any]] = []
        self._audit: list[dict[str, Any]] = []
        self._opened: list[tuple[gateway_login.GatewayLogin, Visit]] = []
        self._kept: dict[str, tuple[Any, tuple[gateway_login.GatewayLogin, Visit]]] = {}
        self._passes = 0
        auth = {"gateways": [OFFICE, BRANCH] if gateways is None else gateways, "ssh_key_max_idle_days": idle_days}
        self.said = {"name": name, "started_at": STARTED_AT, "auth": auth, "sessions": SESSIONS, "steps": self.steps}
        config = config_from_mapping(
            {
                "server": {"public_base_url": PUBLIC},
                "auth": auth
                | {
                    "mode": "header",
                    "header_mode_acknowledged": True,
                    "worker_bearer_token": "not-a-secret-only-for-this-corpus",
                },
                "sessions": [session | {"connector_type": "shell", "auto_start": False} for session in SESSIONS],
            }
        )
        build = mock.patch.object(
            factory_impl,
            "_build_gateway_logins",
            lambda *wired: _build_gateway_logins(*wired, clock=lambda: float(self.now)),
        )
        with build:
            app = create_server_app(config, api_only=True)
        self.now = NOW
        self._logins = app.state.uterm_gateway_logins
        self._client = TestClient(app)

    def __enter__(self) -> Scenario:
        self._patches = [
            mock.patch.object(gateway_login, "RECHECK_EVERY_S", DAY),
            mock.patch.object(gateway_login, "audit_event", self._audited),
            mock.patch.object(ssh_key_routes, "audit_event", self._audited),
        ]
        for patch in self._patches:
            patch.start()
        if self._logins is not None:
            opened = self._logins.opened
            self._logins.opened = lambda login, visit: (self._opened.append((login, visit)), opened(login, visit))
        self._client.__enter__()
        return self

    def __exit__(self, *exc: object) -> None:
        for ws, _login in self._kept.values():
            ws.__exit__(None, None, None)
        self._client.__exit__(None, None, None)
        for patch in self._patches:
            patch.stop()

    def _audited(self, action: str, *, source_ip: str = "", **event: Any) -> None:
        self._audit.append({"action": action, "session_id": ""} | event)

    # -- requests ---------------------------------------------------------

    def make_pass(self, act: str, key: str = "laptop", *, gateway: str = "office", **said: Any) -> list[str]:
        self._passes += 1
        name = f"{self.said['name']} {self._passes}"
        body = claims(name, iss=gateway, act=act, fp=fingerprint(key), iat=self.now, exp=self.now + 30)
        return [f"UtermGateway {token(body | said, key=gateway)}"]

    def step(self, what: str, **request: Any) -> dict[str, Any]:
        """Send *request*, and write down what came of it."""
        self._audit.clear()
        row: dict[str, Any] = {"what": what, "at": self.now, **request}
        if "method" in request:
            socket = request["method"] == "WS"
            row["answer"] = self._open(request) if socket else self._ask(request)
        if "says" in request:
            row["answer"] = self._say(request["socket"], request["says"])
        row["closed"] = self._closed()
        row["audit"] = list(self._audit)
        self.steps.append(row)
        return row

    def _headers(self, request: dict[str, Any]) -> Any:
        headers = [("authorization", value) for value in request.get("authorization", [])]
        who = request.get("person")
        if who is not None:
            headers += [("x-uterm-principal", who["subject"]), ("x-uterm-role", who["role"])]
            if who["tenant"] is not None:
                headers.append(("x-uterm-tenant", who["tenant"]))
        return httpx2.Headers([*headers, *request.get("others", {}).items()])

    def _ask(self, request: dict[str, Any]) -> dict[str, Any]:
        body = {"json": request["body"]} if "body" in request else {}
        answer = self._client.request(request["method"], request["path"], headers=self._headers(request), **body)
        return {"status": answer.status_code, "body": answer.json()}

    def _open(self, request: dict[str, Any]) -> dict[str, Any]:
        ws = self._client.websocket_connect(request["path"], headers=self._headers(request))
        try:
            ws.__enter__()
        except WebSocketDenialResponse as exc:
            return {"refused": exc.status_code}
        decoder = ControlFrameDecoder()
        chunks: list[Any] = []
        while not chunks:
            message = ws.receive()
            if message["type"] == "websocket.close":
                ws.__exit__(None, None, None)
                return {"code": message["code"], "reason": message["reason"]}
            chunks = decoder.feed(message["text"])
        if "keep" in request:
            self._kept[request["keep"]] = (ws, self._opened[-1])
        else:
            ws.__exit__(None, None, None)
        return {"role": chunks[0].control["role"]}

    def _say(self, socket: str, frame: dict[str, Any]) -> dict[str, Any]:
        ws, _login = self._kept[socket]
        ws.send_text(encode_control_frame(frame))
        decoder = ControlFrameDecoder()
        while True:
            for chunk in decoder.feed(ws.receive_text()):
                if isinstance(chunk, ControlChunk) and chunk.control["type"] == "error":
                    return dict(chunk.control)

    def _closed(self) -> list[dict[str, Any]]:
        if self._logins is None:
            return []
        self._client.portal.call(self._logins.recheck)
        closed = []
        for name in [name for name, (_ws, (_login, visit)) in self._kept.items() if visit.ended.is_set()]:
            ws, _login = self._kept.pop(name)
            while (message := ws.receive())["type"] != "websocket.close":
                pass
            closed.append({"socket": name, "code": message["code"], "reason": message["reason"]})
            ws.__exit__(None, None, None)
        return closed

    # -- what is asked most -----------------------------------------------

    def add(self, who: dict[str, Any], key: str = "laptop", what: str = "", **payload: Any) -> dict[str, Any]:
        body = {"public_key": key_line(key), "name": key} | payload
        what = what or f"{who['subject']} adds the key {key}"
        return self.step(what, person=who, method="POST", path="/api/ssh-keys", body=body)

    def remove(self, who: dict[str, Any], key: str = "laptop", what: str = "") -> dict[str, Any]:
        path = "/api/ssh-keys/" + quote(fingerprint(key), safe="")
        return self.step(what or f"{who['subject']} removes the key {key}", person=who, method="DELETE", path=path)

    def list(self, who: dict[str, Any], *, everybody: bool = False) -> dict[str, Any]:
        what = f"{who['subject']} looks at {'all keys' if everybody else 'their keys'}"
        path = "/api/ssh-keys" + ("?all=true" if everybody else "")
        return self.step(what, person=who, method="GET", path=path)

    def sign_in(self, who: dict[str, Any], what: str = "", **others: str) -> dict[str, Any]:
        more = {"others": others} if others else {}
        what = what or f"{who['subject']} signs in as {who['role']}"
        return self.step(what, person=who, method="GET", path="/api/ssh-keys", **more)

    def ask_key(self, key: str = "laptop", what: str = "", *, gateway: str = "office") -> dict[str, Any]:
        authorization = self.make_pass("key", key, gateway=gateway)
        path = "/api/gateway/key"
        return self.step(what or f"is {key} known", authorization=authorization, method="POST", path=path)

    def ask_sessions(self, key: str = "laptop", what: str = "", *, gateway: str = "office") -> dict[str, Any]:
        authorization = self.make_pass("sessions", key, gateway=gateway)
        what = what or f"the sessions for {key} through {gateway}"
        return self.step(what, authorization=authorization, method="GET", path="/api/gateway/sessions")

    def open(
        self, session: str, key: str = "laptop", what: str = "", *, gateway: str = "office", keep: str | None = None
    ) -> dict[str, Any]:
        authorization = self.make_pass("open", key, gateway=gateway, sid=session)
        more = {} if keep is None else {"keep": keep}
        what = what or f"{key} opens {session} through {gateway}"
        path = f"/ws/browser/{session}/term"
        return self.step(what, authorization=authorization, method="WS", path=path, **more)

    def every_door(self, key: str = "laptop", *, gateway: str = "office") -> None:
        self.ask_key(key, gateway=gateway)
        self.ask_sessions(key, gateway=gateway)
        self.open("public", key, gateway=gateway)


def one_key() -> dict[str, Any]:
    with Scenario("one key, from its adding to its removal") as at:
        at.every_door()
        at.add(ALICE, name=" laptop ")
        at.now += 5
        at.every_door()
        for session in ("alices", "operators", "nobodys", "nosuch"):
            at.open(session)
        at.list(ALICE)
        at.remove(ALICE)
        at.every_door()
        at.add(person("bob", "viewer"), what="somebody else may have it now")
        at.ask_sessions()
        return at.said


def roles() -> dict[str, Any]:
    with Scenario("every role through every gateway") as at:
        for role in ("viewer", "operator", "admin"):
            at.add(person(f"a {role}", role), role)
            for gateway in ("office", "branch"):
                at.ask_sessions(role, gateway=gateway)
                for session in ("public", "operators", "nobodys"):
                    at.open(session, role, gateway=gateway)
        return at.said


def tenants() -> dict[str, Any]:
    with Scenario("a key reaches the sessions of its person's tenant") as at:
        for who in (
            ALICE,
            person("alice", tenant="globex"),
            person("alice", tenant=None),
            person("boss", "admin", None),
        ):
            key = f"{who['subject']} of {who['tenant']}"
            at.add(who, key)
            for gateway in ("office", "branch"):
                at.ask_sessions(key, gateway=gateway)
                for session in ("public", "operators", "alices", "nosuch"):
                    at.open(session, key, gateway=gateway)
        return at.said


def idle() -> dict[str, Any]:
    with Scenario("a person who stays away", idle_days=2) as at:
        at.add(ALICE)
        at.now += DAY
        at.sign_in(ALICE)
        at.now += 2 * DAY - 1
        at.every_door()
        at.now += 1
        at.every_door()
        at.list(ROOT, everybody=True)
        at.sign_in(person("alice", tenant="globex"), "a namesake elsewhere signs in")
        at.sign_in(ALICE | {"tenant": None}, "a namesake without a tenant signs in")
        at.sign_in(ALICE, "a program with an API key asks", **{"x-api-key": "whatever"})
        at.ask_key(what="still asleep")
        at.sign_in(ALICE)
        at.every_door()
        return at.said


def expired() -> dict[str, Any]:
    with Scenario("a key that an admin gave a program", idle_days=1) as at:
        at.add(ROOT, "robot", **(GIVEN | {"expires_in_s": 3 * DAY}))
        at.now += 3 * DAY - 1
        at.every_door("robot")
        at.now += 1
        at.every_door("robot")
        at.list(ROOT, everybody=True)
        at.remove(ROOT, "robot")
        return at.said


def follows() -> dict[str, Any]:
    with Scenario("the role follows the person") as at:
        at.add(ALICE, "own")
        at.add(ROOT, "given", **(GIVEN | {"subject": "alice"}))
        for role in ("admin", "viewer", "operator", "admin"):
            at.sign_in(person("alice", role))
            for key in ("own", "given"):
                at.ask_sessions(key, gateway="branch")
        at.sign_in(person("alice", "viewer", "globex"), "a namesake elsewhere is a viewer")
        at.sign_in(person("alicia", "viewer"))
        at.ask_sessions("own", gateway="branch")
        return at.said


def spoiled() -> dict[str, Any]:
    with Scenario("passes that open nothing") as at:
        at.add(ALICE)
        door: dict[str, Any] = {"method": "GET", "path": "/api/gateway/sessions"}
        used = at.make_pass("sessions")
        at.step("good", authorization=used, **door)
        at.step("a second time", authorization=used, **door)
        at.step("for another door", authorization=at.make_pass("key"), **door)
        at.step("for another server", authorization=at.make_pass("sessions", aud="https://other.example"), **door)
        at.step("of a gateway nobody configured", authorization=at.make_pass("sessions", gateway="stranger"), **door)
        at.step("in the name of another", authorization=at.make_pass("sessions", iss="branch"), **door)
        at.step("out of date", authorization=at.make_pass("sessions", iat=NOW - 100, exp=NOW - 70), **door)
        both = [*at.make_pass("sessions"), "Bearer whatever"]
        at.step("beside another header", authorization=both, **door)
        for header, value in (("cookie", "a=b"), ("x-api-key", "whatever")):
            sent = at.make_pass("sessions")
            at.step(f"beside {header}", authorization=sent, others={header: value}, **door)
        at.step(
            "as a bearer token", authorization=[at.make_pass("sessions")[0].replace("UtermGateway", "Bearer")], **door
        )
        spoiled = [at.make_pass("sessions", "nobody")[0][:-4] + "AAAA"]
        at.step("spoiled, beside an admin's login", authorization=spoiled, person=ROOT, **door)
        at.step("an admin without a pass", person=ROOT, **door)
        at.step("an admin asks for a key", person=ROOT, method="POST", path="/api/gateway/key")
        at.step("nobody", **door)
        for method, path in (
            ("GET", "/api/sessions"),
            ("GET", "/api/ssh-keys"),
            ("DELETE", "/api/ssh-keys/" + quote(fingerprint("laptop"), safe="")),
        ):
            for act in ("key", "sessions"):
                sent = at.make_pass(act)
                at.step(f"{act} at {method} {path}", authorization=sent, person=ALICE, method=method, path=path)
        body = {"public_key": key_line("another"), "name": "x"}
        at.step("to add a key", authorization=at.make_pass("key"), method="POST", path="/api/ssh-keys", body=body)
        for path in ("/ws/browser/operators/term", "/ws/browser/nosuch/term"):
            at.step(
                f"for the session public at {path}",
                authorization=at.make_pass("open", sid="public"),
                method="WS",
                path=path,
            )
        sent = at.make_pass("sessions")
        at.step("for the list, at a session", authorization=sent, method="WS", path="/ws/browser/public/term")
        at.list(ALICE)
        return at.said


def just_started() -> dict[str, Any]:
    with Scenario("the first seconds") as at:
        at.now = STARTED_AT
        at.add(ALICE)
        for at.now in (STARTED_AT, STARTED_AT + 2, STARTED_AT + 3):
            at.every_door()
            # Whether the key is known makes no difference, and only a gateway is told.
            at.ask_sessions("nobody")
            forged = at.make_pass("sessions")[0][:-4] + "AAAA"
            at.step("forged", authorization=[forged], method="GET", path="/api/gateway/sessions")
        return at.said


def registering() -> dict[str, Any]:
    with Scenario("who may register what") as at:
        for field in GIVEN:
            at.add(ALICE, what=f"an operator says {field}", **{field: GIVEN[field]})
        at.add(ALICE, what="an operator says all of it, of themselves", subject="alice", role="viewer", expires_in_s=60)
        at.add(person("share:public:guest", "admin"), what="somebody with a share link")
        at.add(person("apikey:0123", "admin"), what="somebody with an API key")
        body = {"public_key": key_line("laptop"), "name": "laptop"}
        at.step("somebody not signed in", method="POST", path="/api/ssh-keys", body=body)
        for said in (
            {"public_key": 5},
            {"public_key": "ssh-ed25519 AAAA"},
            {"name": 5},
            {"name": " "},
            {"name": "a" * 65},
            {"name": "\u202egpj"},
            {"tenant_id": "globex"},
            {"subject": "deploy"},
            {"role": "operator"},
            {"expires_in_s": 3600},
            {"subject": "deploy", "role": "operator"},
            *(
                GIVEN | {"subject": subject}
                for subject in ("", " x", "x\n", "x" * 257, "anonymous", "share:a:b", "apikey:a", None)
            ),
            *(GIVEN | {"role": role} for role in ("", "Admin", None, True, ["admin"])),
            *(GIVEN | {"expires_in_s": seconds} for seconds in (59, 60.5, 365 * DAY + 1, True, None, "3600")),
        ):
            at.add(ROOT, what="an admin says " + json.dumps(said), **said)
        at.add(ROOT, "short", **(GIVEN | {"expires_in_s": 60}))
        at.add(ROOT, "long", **(GIVEN | {"expires_in_s": 365 * DAY, "role": "admin", "subject": "x" * 256}))
        at.add(ALICE)
        for who in (ALICE, person("bob"), person("root", "admin", "globex")):
            at.add(who, what=f"{who['subject']} of {who['tenant']} adds the same key")
        at.add(ROOT, what="an admin gives it to somebody else", **GIVEN)
        for number in range(2, 21):
            at.add(ALICE, f"key {number}")
        at.add(ALICE, "key 21")
        at.add(ROOT, "key 21", **(GIVEN | {"subject": "alice"}))
        at.add(person("alice", tenant="globex"), "key 21")
        return at.said


def seeing() -> dict[str, Any]:
    with Scenario("who sees and removes which keys") as at:
        nowhere = person("root", "admin", None)
        at.add(ALICE, "a")
        at.add(person("bob", "viewer"), "b")
        at.add(person("alice", tenant="globex"), "c")
        at.add(person("alice", tenant=None), "d")
        for who in (ALICE, ROOT, nowhere, person("root", "admin", "globex")):
            at.list(who)
            at.list(who, everybody=True)
        for who in (
            person("bob"),
            person("alice", tenant="globex"),
            person("alice", tenant=None),
            person("root", "admin", "globex"),
        ):
            at.remove(who, "a", f"{who['subject']} of {who['tenant']} removes the key a")
        at.remove(person("share:public:guest"), "a")
        at.remove(ALICE, "never registered")
        at.remove(ROOT, "a")
        at.remove(ROOT, "a", "once more")
        at.remove(person("bob", tenant=None), "b", "bob of None removes the key b")
        for key in "bcd":
            at.remove(nowhere, key, f"root of None removes the key {key}")
        at.list(nowhere, everybody=True)
        return at.said


def closing() -> dict[str, Any]:
    with Scenario("connections end with what let them in") as at:
        at.add(ALICE)
        at.add(ALICE, "other")
        at.open("public", keep="first")
        at.open("operators", keep="second")
        at.open("public", "other", keep="third")
        at.remove(ALICE)
        at.sign_in(person("alice", "admin"), "a rise that this gateway caps anyway")
        at.open("public", "other", gateway="branch", keep="fourth")
        said = {"type": "fanout_send", "group_id": "all", "data": "x"}
        at.step("an admin asks for more sessions than the one", socket="fourth", says=said)
        at.sign_in(ALICE, "operator again")
        at.sign_in(person("alice", "viewer"), "a viewer")
        at.open("public", "other", keep="fifth")
        at.add(ROOT, "robot", **GIVEN)
        at.open("public", "robot", keep="sixth")
        at.now += 3599
        at.step("a second before the end")
        at.now += 1
        at.step("the end of the key robot")
        at.now = NOW + 30 * DAY - 1
        at.step("a second before the idle limit")
        at.now += 1
        at.step("the idle limit")
        return at.said


def without() -> dict[str, Any]:
    with Scenario("a server without gateways", gateways=[]) as at:
        at.list(ALICE)
        at.add(ALICE)
        at.remove(ALICE)
        at.ask_key()
        at.ask_sessions()
        at.open("public")
        return at.said


def scenarios() -> list[dict[str, Any]]:
    return [
        make()
        for make in (
            one_key, roles, tenants, idle, expired, follows, spoiled, just_started, registering, seeing, closing, without,
        )
    ]  # fmt: skip


def sign_ins() -> list[dict[str, Any]]:
    rows: list[tuple[str, dict[str, Any]]] = [
        ("a person", {}),
        ("a person with all scopes", {"scopes": ["*"]}),
        ("all scopes among others", {"scopes": ["*", "read"]}),
        ("a token that was narrowed", {"scopes": ["read"]}),
        ("nobody", {"subject_id": "anonymous"}),
        ("an empty name", {"subject_id": ""}),
        ("a share link", {"subject_id": "share:demo:guest"}),
        ("a name that begins like one", {"subject_id": "sharekeeper"}),
        ("an API key", {"subject_id": "apikey:0123"}),
        ("a tunnel's link", {"tunnel_share": True}),
        ("an admin of one session", {"admin_session_scope": "demo"}),
        ("a person who holds a link besides", {"link": "share:demo:guest"}),
        ("only a link", {"subject_id": "holder", "link": "holder"}),
    ]
    made = []
    for name, said in rows:
        principal = {
            "subject_id": "alice",
            "scopes": [],
            "tunnel_share": False,
            "admin_session_scope": None,
            "link": None,
        }
        principal |= said
        link = principal["link"]
        judged = Principal(
            subject_id=principal["subject_id"],
            scopes=frozenset(principal["scopes"]),
            tunnel_share=principal["tunnel_share"],
            admin_session_scope=principal["admin_session_scope"],
            link=None if link is None else Principal(subject_id=link),
        )
        made.append({"name": name, "principal": principal, "ordinary": is_ordinary_sign_in(judged)})
    return made


def terminals() -> list[dict[str, Any]]:
    most = 2**32 - 1
    made = []
    for columns, rows in (
        (80, 24), (0, 0), (1, 1), (1000, 1000), (1001, 24), (80, 1001), (5000, 5000), (65_536, 65_536),
        (2**31, 2**31), (most, most), (most, 24), (80, most),
    ):  # fmt: skip
        channel = SimpleNamespace(get_terminal_size=lambda size=(columns, rows, most, most): size)
        shell = Shell(None, None, "", None, Allowance())  # type: ignore[arg-type]
        shell.connection_made(channel)  # type: ignore[arg-type]
        shown = Screen(shell).paint(ControlChunk({"type": "snapshot", "screen": ""}))
        made.append(
            {
                "columns": columns,
                "rows": rows,
                "taken": dict(zip(("columns", "rows"), shell.size, strict=True)),
                "scrolled": shown.count(b"\r\n"),
            }
        )
    return made


def environments() -> list[dict[str, Any]]:
    made = []
    for name, sent in (
        ("nothing", []),
        ("what a client sends", [("LANG", 11), ("LC_ALL", 11), ("COLORTERM", 9)]),
        ("as many as there may be", [(f"V{number:02}", 0) for number in range(32)]),
        ("one more", [(f"V{number:02}", 0) for number in range(33)]),
        ("the same one again and again", [("A", 1)] * 33),
        ("as long as they may be", [("A", 1023)]),
        ("one byte more", [("A", 1024)]),
        ("as long together", [("A", 511), ("B", 511)]),
        ("one byte more together", [("A", 511), ("B", 512)]),
        ("nameless ones", [("", 0)] * 33),
        ("a name that is too long", [("A" * 1025, 0)]),
        ("a small one after one too large", [("A", 1024), ("B", 0)]),
    ):
        allowance = Allowance()
        taken = 0
        while taken < len(sent) and allowance.take(sent[taken][0].encode(), b"x" * sent[taken][1]):
            taken += 1
        variables = [{"name": variable, "value_bytes": size} for variable, size in sent]
        made.append({"name": name, "variables": variables, "taken": taken, "ends": taken < len(sent)})
    return made


def main() -> None:
    corpus = {
        "startup": startup(),
        "sign_ins": sign_ins(),
        "terminals": terminals(),
        "environments": environments(),
        "environment_timing": [
            {"first": 31, "late_name": "COLORTERM", "late_value": "truecolor", "accepted": False, "next": 1},
        ],
        "scenarios": scenarios(),
    }
    OUT.write_text(json.dumps(corpus, indent=1, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
