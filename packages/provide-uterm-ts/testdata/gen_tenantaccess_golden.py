#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for: sessions belong to a tenant.

A server in header mode, which holds nobody to a rate, has the ``sessions``, none of them started and no
worker connected. Of the ``people``, two of the same name in different tenants
are two people, and an admin without a tenant administers the whole server.

``doors`` are all requests that name a session. Each person has a server of
their own and makes them in this order, each for one session after the other.
``unknown`` is the answer to an admin of another tenant for an id that there is
not, with ``*`` for that id. ``answers`` says for each session what each person
gets: ``"not there"`` is that very answer, for this session's id, ``"refused"``
is a 403, and a number is the status of whoever is let in. A port that lets
somebody in and answers with another status has not got the tenant wrong.
Taking away a tunnel's tokens answers the same either way: there ``"not
there"`` says that the session, which had tokens, has them still.

``sockets`` are the terminal and the console of a session, with a worker
connected: the ``role`` that somebody has there and whether the hello offers
``presence``, or the code and reason that the socket is closed with, or the
``status`` and ``body`` of the answer to a handshake that opens none. Last are the
two of whoever runs a session, whom no name lets in: only the token does.

The other parts:

- ``lists``: what ``GET /api/sessions`` and a bulk delete of everything reach,
  and ``owners`` and ``tenants``, whose each session is said to be, there and for
  that one: null for somebody who only watches it, as for a session that nobody
  owns, or that is of no tenant.
- ``events``: what is ``written`` about ``session_id``, by ``type`` and ``data``,
  and ``watching``, the data as those read it who are not of its tenant; null
  if they do not get that event. The ``insiders`` read it as it was written. It
  is the same for ``GET .../events``, ``.../events/watch`` and ``.../events/stream``.
- ``frames``: which frames that the hub sends to all browsers of a session
  reach those who are not of its tenant.
- ``makes``: every request that makes a session or a profile. It gets the
  tenant of whoever makes it, and ``refused`` is the answer to one that says
  which tenant.
- ``profiles``: like ``doors``, for a profile of alice of acme.
- ``logins``: a login of alice of acme on a terminal is open, and somebody
  tells of a login (``event``) of the same name on the same terminal.
  ``there`` is whether alice's session is there afterwards.
- ``previous``: sessions of alice of acme that have ended: what each person
  lists, and gets for one (as in ``doors``).
- ``approvals``: which commands that wait each person sees and may decide.
- ``groups``: a fan-out group made by ``by`` of ``members`` (an answer as in
  ``doors``; the ``error`` for a member that is not there names it), and who
  sees one that boss of acme made and granted to ``ann``.
- ``leases``: who may end a lease that somebody else took. A ``link`` is the
  tunnel's control link, held besides.
- ``connections``: with one connection allowed for each person, whether the
  second person gets one while the first has one.
- ``adhoc``: the role at a worker that no session describes, by whether
  ``auth.allow_adhoc_browser_observers`` is on; null for none.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_tenantaccess_golden.py
"""

from __future__ import annotations

import asyncio
import json
import logging
import os
import re
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest import mock

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

OUT = Path(__file__).with_name("tenantaccess_golden.json")
WORKER_TOKEN = "w" * 40
NOWHERE = "nowhere"
LEASE = "00000000-0000-0000-0000-000000000000"
CONTROL_LINK = "the-control-link"

PEOPLE: dict[str, dict[str, str | None]] = {
    "alice of acme": {"subject": "alice", "role": "operator", "tenant": "acme"},
    "bob of acme": {"subject": "bob", "role": "operator", "tenant": "acme"},
    "vic of acme": {"subject": "vic", "role": "viewer", "tenant": "acme"},
    "boss of acme": {"subject": "boss", "role": "admin", "tenant": "acme"},
    "ann of acme": {"subject": "ann", "role": "admin", "tenant": "acme"},
    "alice of globex": {"subject": "alice", "role": "operator", "tenant": "globex"},
    "boss of globex": {"subject": "boss", "role": "admin", "tenant": "globex"},
    "ann of globex": {"subject": "ann", "role": "admin", "tenant": "globex"},
    "alice of none": {"subject": "alice", "role": "operator", "tenant": None},
    "root": {"subject": "root", "role": "admin", "tenant": None},
}
#: Who asks at the doors.
ASKING = [name for name in PEOPLE if not name.startswith("ann")]
STRANGER = "boss of globex"


def _session(session_id: str, visibility: str, owner: str | None, tenant_id: str | None) -> dict[str, Any]:
    return {"session_id": session_id, "visibility": visibility, "owner": owner, "tenant_id": tenant_id}


SESSIONS = [
    _session("acmes-private", "private", "alice", "acme"),
    _session("acmes-operator", "operator", "alice", "acme"),
    _session("acmes-public", "public", "alice", "acme"),
    _session("nobodys-private", "private", "alice", None),
    _session("nobodys-operator", "operator", None, None),
    _session("nobodys-public", "public", None, None),
]
IDS = [str(session["session_id"]) for session in SESSIONS]

_API = "/api/sessions/{session_id}"
_HIJACK = "/worker/{worker_id}/hijack"
_GUI = f"{_HIJACK}/{{hijack_id}}/gui"
#: Every request with a session's id in it. (method, path, body).
DOORS: list[tuple[str, str, dict[str, Any] | None]] = [
    ("GET", _API, None),
    ("PATCH", _API, {"display_name": "renamed"}),
    ("POST", f"{_API}/connect", None),
    ("POST", f"{_API}/disconnect", None),
    ("POST", f"{_API}/restart", None),
    ("POST", f"{_API}/clear", None),
    ("POST", f"{_API}/analyze", None),
    ("POST", f"{_API}/mode", {"input_mode": "open"}),
    ("POST", f"{_API}/annotate", {"label": "here"}),
    ("GET", f"{_API}/snapshot", None),
    ("GET", f"{_API}/events", None),
    ("GET", f"{_API}/events/watch?timeout_ms=100", None),
    ("GET", f"{_API}/events/stream", None),
    ("GET", f"{_API}/recording", None),
    ("GET", f"{_API}/recording/entries", None),
    ("GET", f"{_API}/recording/download", None),
    ("POST", f"{_API}/viewers/revoke", None),
    ("GET", f"{_API}/webhooks", None),
    ("POST", f"{_API}/webhooks", {"url": "http://127.0.0.1:9/hook"}),
    ("DELETE", f"{_API}/webhooks/{{webhook_id}}", None),
    ("DELETE", "/api/tunnels/{tunnel_id}/tokens", None),
    ("POST", "/api/tunnels/{tunnel_id}/tokens/rotate", None),
    ("GET", "/app/session/{session_id}", None),
    ("GET", "/app/operator/{session_id}", None),
    ("GET", "/app/replay/{session_id}", None),
    ("GET", "/app/inspect/{session_id}", None),
    ("POST", "/worker/{worker_id}/disconnect_worker", None),
    ("POST", "/worker/{worker_id}/input_mode", {"input_mode": "open"}),
    ("POST", "/worker/{worker_id}/gui/attach", {}),
    ("POST", f"{_HIJACK}/acquire", {"lease_s": 60}),
    ("POST", f"{_HIJACK}/{{hijack_id}}/heartbeat", {"lease_s": 60}),
    ("POST", f"{_HIJACK}/{{hijack_id}}/release", None),
    ("POST", f"{_HIJACK}/{{hijack_id}}/send", {"keys": "x"}),
    ("POST", f"{_HIJACK}/{{hijack_id}}/step", None),
    ("GET", f"{_HIJACK}/{{hijack_id}}/snapshot", None),
    ("GET", f"{_HIJACK}/{{hijack_id}}/events", None),
    ("GET", f"{_GUI}/screenshot", None),
    ("POST", f"{_GUI}/click", {"x": 1, "y": 1}),
    ("POST", f"{_GUI}/drag", {"start_x": 1, "start_y": 1, "end_x": 2, "end_y": 2}),
    ("POST", f"{_GUI}/key", {"key": "Return"}),
    ("POST", f"{_GUI}/type", {"text": "x"}),
    ("DELETE", _API, None),
]
#: What has a session's id in it too, and goes by a token or is said elsewhere here.
ELSEWHERE = {
    ("GET", "/s/{session_id}"),
    ("WS", "/ws/worker/{worker_id}/term"),
    ("WS", "/tunnel/{worker_id}"),
    ("WS", "/ws/browser/{worker_id}/term"),
    ("WS", f"{_GUI}/vnc"),
    ("GET", "/api/previous-sessions/{session_id}"),
    ("PATCH", "/api/previous-sessions/{session_id}"),
}


def _headers(name: str) -> dict[str, str]:
    who = PEOPLE[name]
    said = {"x-uterm-principal": who["subject"], "x-uterm-role": who["role"], "x-uterm-tenant": who["tenant"]}
    return {header: value for header, value in said.items() if value is not None}


def _app(*, sessions: list[dict[str, Any]] | None = None, observers: bool = False, **config: Any) -> Any:
    from provide.uterm.server import app as server_app
    from provide.uterm.server.config import config_from_mapping

    home = Path(os.environ["HOME"])
    described = SESSIONS if sessions is None else sessions
    settings = {
        "auth": {
            "mode": "header",
            "header_mode_acknowledged": True,
            "worker_bearer_token": WORKER_TOKEN,
            "allow_adhoc_browser_observers": observers,
        },
        # Exercise presence visibility for configured sessions just as the replay clients do.
        "sessions": [one | {"connector_type": "shell", "auto_start": False, "presence": True} for one in described],
        "profiles": {"directory": str(home / "profiles")},
        "recording": {"directory": str(home / "recordings")},
        "session_persistence": {"previous_keep_days": 7, "state_dir": str(home / "capture")},
        "rest_acquire_rate_limit_per_sec": 1000,
    } | config
    with mock.patch.object(server_app, "_validate_frontend_assets"):
        return server_app.create_server_app(config_from_mapping(settings))


@contextmanager
def _server(**config: Any) -> Iterator[Any]:
    from starlette.testclient import TestClient

    client = TestClient(_app(**config), raise_server_exceptions=False, follow_redirects=False)
    client.headers.clear()
    with client:
        client.app.state.uterm_tunnel_tokens.update({session_id: {"tunnel_type": "terminal"} for session_id in IDS})
        yield client


def _stream_status(client: Any, path: str, headers: dict[str, str]) -> tuple[int, bytes]:
    """What a stream that nobody waits for begins with."""
    told: list[dict[str, Any]] = [{"type": "http.request", "body": b""}, {"type": "http.disconnect"}]
    said: list[Any] = []

    async def receive() -> Any:
        return told.pop(0) if len(told) > 1 else told[0]

    async def send(message: Any) -> None:
        said.append(message)

    raw = [(name.encode(), value.encode()) for name, value in headers.items()]
    scope = {"type": "http", "method": "GET", "path": path, "query_string": b"", "headers": raw}
    client.portal.call(client.app, scope, receive, send)
    status = next(int(one["status"]) for one in said if one["type"] == "http.response.start")
    return status, b"".join(one.get("body", b"") for one in said if one["type"] == "http.response.body")


def _ask(client: Any, door: tuple[str, str, Any], session_id: str, name: str) -> tuple[int, str]:
    method, template, body = door
    path = re.sub(r"\{(session_id|worker_id|tunnel_id)\}", session_id, template)
    path = path.replace("{hijack_id}", LEASE).replace("{webhook_id}", "hook-1")
    if path.endswith("/events/stream"):
        status, raw = _stream_status(client, path, _headers(name))
        return status, raw.decode().replace(session_id, "*")
    answer = client.request(method, path, json=body, headers=_headers(name))
    return answer.status_code, answer.text.replace(session_id, "*")


def _said(answer: tuple[int, str], unknown: tuple[int, str]) -> int | str:
    if answer == unknown:
        return "not there"
    return "refused" if answer[0] == 403 else answer[0]


def _doors() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    with _server() as client:
        for door in DOORS:
            status, body = _ask(client, door, NOWHERE, STRANGER)
            told = {"status": status, "body": json.loads(body)}
            answers: dict[str, dict[str, int | str]] = {session_id: {} for session_id in IDS}
            rows.append({"method": door[0], "path": door[1], "body": door[2], "unknown": told, "answers": answers})
    for name in ASKING:
        with _server() as client:
            for door, row in zip(DOORS, rows, strict=True):
                unknown = _ask(client, door, NOWHERE, STRANGER)
                for session_id in IDS:
                    said = _said(_ask(client, door, session_id, name), unknown)
                    if door[1] == "/api/tunnels/{tunnel_id}/tokens" and said == "not there":
                        said = said if session_id in client.app.state.uterm_tunnel_tokens else 200
                    row["answers"][session_id][name] = said
    return rows


def _check_that_none_is_missing() -> None:
    """A route with a session's id in it has to be said here, or this does not finish."""
    named = re.compile(r"\{(session_id|worker_id|tunnel_id)\}")
    there = set()
    for route in _app().routes:
        contexts = getattr(route, "effective_route_contexts", None)
        for one in contexts() if contexts else [route]:
            one = one if getattr(one, "path", "") else one.starlette_route
            methods = getattr(one, "methods", None) or {"WS"}
            # The route behind the others, which answers 405, takes every method.
            if named.search(one.path) and "OPTIONS" not in methods:
                there |= {(method, one.path) for method in methods - {"HEAD"}}
    known = {(method, path.split("?")[0]) for method, path, _ in DOORS} | ELSEWHERE
    if there != known:
        raise SystemExit(f"the routes that name a session are others: {sorted(there ^ known)}")


# -- sockets -------------------------------------------------------------------


@contextmanager
def _worker(client: Any, session_id: str) -> Iterator[Any]:
    from provide.uterm.control_channel import encode_control_frame

    headers = {"authorization": f"Bearer {WORKER_TOKEN}"}
    with client.websocket_connect(f"/ws/worker/{session_id}/term", headers=headers) as worker:
        worker.send_text(encode_control_frame({"type": "worker_hello", "input_mode": "hijack"}))
        yield worker


def _unopened(client: Any, path: str, name: str) -> dict[str, Any] | None:
    """The answer to a handshake that opens no socket; none if it opens one."""
    from starlette.testclient import WebSocketDenialResponse

    try:
        with client.websocket_connect(path, headers=_headers(name)):
            return None
    except WebSocketDenialResponse as refused:
        return {"status": refused.status_code, "body": refused.text}


def _runs(path: str) -> Callable[[Any, str, str], dict[str, Any]]:
    def opened(client: Any, session_id: str, name: str) -> dict[str, Any]:
        refused = _unopened(client, path.replace("{worker_id}", session_id), name)
        if refused is None:
            raise AssertionError(f"{name} runs {session_id}")
        return refused

    return opened


def _hello(client: Any, session_id: str, name: str) -> dict[str, Any]:
    from starlette.testclient import WebSocketDenialResponse
    from starlette.websockets import WebSocketDisconnect

    from provide.uterm.control_channel import ControlFrameDecoder

    decoder = ControlFrameDecoder()
    try:
        with client.websocket_connect(f"/ws/browser/{session_id}/term", headers=_headers(name)) as browser:
            while True:
                for event in decoder.feed(browser.receive_text()):
                    frame = getattr(event, "control", None) or {}
                    if frame.get("type") == "hello":
                        return {"role": frame["role"], "presence": bool(frame.get("presence_enabled"))}
    except WebSocketDenialResponse as refused:
        return {"status": refused.status_code, "body": refused.text}
    except WebSocketDisconnect as closed:
        return {"code": closed.code, "reason": closed.reason}


def _console(client: Any, session_id: str, name: str) -> dict[str, Any]:
    from starlette.websockets import WebSocketDisconnect

    path = f"{_GUI}/vnc".replace("{worker_id}", session_id).replace("{hijack_id}", LEASE)
    try:
        with client.websocket_connect(path, headers=_headers(name)) as console:
            console.receive_bytes()
    except WebSocketDisconnect as closed:
        return {"code": closed.code, "reason": closed.reason}
    raise AssertionError("there is no console to connect to")


def _sockets() -> list[dict[str, Any]]:
    rows = []
    of_the_worker = ("/ws/worker/{worker_id}/term", "/tunnel/{worker_id}")
    of_the_people = (("/ws/browser/{worker_id}/term", _hello), (f"{_GUI}/vnc", _console))
    for path, opened in (*of_the_people, *((path, _runs(path)) for path in of_the_worker)):
        answers: dict[str, dict[str, Any]] = {}
        with _server() as client:
            for session_id in [*IDS, NOWHERE]:
                with _worker(client, session_id):
                    answers[session_id] = {name: opened(client, session_id, name) for name in ASKING}
        rows.append({"path": path, "answers": answers})
    return rows


# -- the rest --------------------------------------------------------------------


def _lists() -> dict[str, dict[str, Any]]:
    lists = {}
    for name in ASKING:
        with _server() as client:
            records = client.get("/api/sessions", headers=_headers(name)).json()
            owners = {str(one["session_id"]): one["owner"] for one in records}
            tenants = {str(one["session_id"]): one["tenant_id"] for one in records}
            for one, owner in owners.items():
                record = client.get(f"/api/sessions/{one}", headers=_headers(name)).json()
                assert (record["owner"], record["tenant_id"]) == (owner, tenants[one])
            deleted = client.request("DELETE", "/api/sessions", json={"filter": {}}, headers=_headers(name))
            left = [one["session_id"] for one in client.get("/api/sessions", headers=_headers("root")).json()]
        gone = [session_id for session_id in IDS if session_id not in left]
        lists[name] = {
            "listed": sorted(owners),
            "owners": owners,
            "tenants": tenants,
            "bulk_delete": deleted.status_code,
            "deleted": sorted(gone),
        }
    return lists


# A type with nothing special about it stands for all others.
WRITTEN: list[tuple[str, dict[str, Any]]] = [
    ("hijack_acquired", {"hijack_id": "h1", "owner": "alice", "lease_s": 60}),
    ("hijack_heartbeat", {"hijack_id": "h1", "lease_s": 60}),
    ("hijack_released", {"hijack_id": "h1", "owner": "alice"}),
    ("input_send", {"owner": "dashboard_ws", "keys": "ls"}),
    ("annotation", {"label": "here", "description": "", "severity": "info", "source": "agent", "principal": "alice"}),
    ("terminal.fanout.hold", {"group_id": "g", "command": "reboot", "request_id": "r1", "principal": "alice"}),
    ("approval_resolved", {"request_id": "r1", "outcome": "rejected", "detail": "not today"}),
    ("anything", {"owner": None, "principal": "alice", "nested": {"owner": "stays"}, "n": 1}),
    ("anything", {"tenant_id": "acme", "nested": {"tenant_id": "stays"}}),
    ("anything", {}),
]


def _events() -> dict[str, Any]:
    session_id = IDS[2]
    read = {}
    for name in ASKING:
        with _server() as client, _worker(client, session_id):
            for kind, data in WRITTEN:
                client.portal.call(client.app.state.uterm_hub.append_event, session_id, kind, dict(data))
            events = client.get(f"/api/sessions/{session_id}/events", headers=_headers(name)).json()
        # Not what the coming of the worker wrote.
        read[name] = [(one["type"], one["data"]) for one in events if one["type"] in dict(WRITTEN)]
    insiders = [name for name, events in read.items() if events == WRITTEN]
    watching = read[STRANGER]
    assert all(events == watching for name, events in read.items() if name not in insiders)
    rows = []
    for kind, data in WRITTEN:
        gets = bool(watching) and watching[0][0] == kind
        rows.append({"type": kind, "data": data, "watching": watching.pop(0)[1] if gets else None})
    assert not watching
    return {"session_id": session_id, "written": rows, "insiders": insiders}


FRAMES = ["analysis", "fanout_input", "http_req", "input_mode_changed", "presence_update", "presence_sync"]
FRAMES += ["presence_leave", "control_transfer", "snapshot", "worker_connected"]


def _frames() -> dict[str, bool]:
    from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame

    session_id = IDS[2]
    path = f"/ws/browser/{session_id}/term"
    got: dict[str, list[str]] = {}
    with _server() as client, _worker(client, session_id):
        hub = client.app.state.uterm_hub
        for name in ("alice of acme", STRANGER):
            decoder = ControlFrameDecoder()
            with client.websocket_connect(path, headers=_headers(name)) as browser:
                browser.send_text(encode_control_frame({"type": "ping"}))
                seen: list[Any] = []

                def until(kind: str, browser: Any = browser, decoder: Any = decoder, seen: Any = seen) -> None:
                    while kind not in seen:
                        frames = decoder.feed(browser.receive_text())
                        seen += [getattr(frame, "control", {}).get("type") for frame in frames]

                until("pong")
                seen.clear()
                for kind in [*FRAMES, "the_end"]:
                    client.portal.call(hub.broadcast, session_id, {"type": kind, "screen": "", "cols": 80, "rows": 25})
                until("the_end")
                got[name] = [kind for kind in seen if kind in FRAMES]
    assert got["alice of acme"] == FRAMES
    return {kind: kind in got[STRANGER] for kind in FRAMES}


_PROFILE = {"name": "p", "connector_type": "ssh", "host": "192.0.2.1"}
_LOGIN = {"event": "open", "username": "alice", "tty": "pts/7"}


def _makes() -> list[dict[str, Any]]:
    rows = []
    asked: list[tuple[str, str, dict[str, Any]]] = [
        ("POST", "/api/sessions", {"session_id": "made", "connector_type": "shell"}),
        ("POST", "/api/connect", {"connector_type": "shell"}),
        ("POST", "/api/tunnels", {}),
        ("POST", "/api/pam-events", _LOGIN),
        ("POST", "/api/profiles", _PROFILE),
        ("POST", "/api/profiles/{profile_id}/connect", {}),
    ]
    for method, template, body in asked:
        made: dict[str, str | None] = {}
        for name in ("alice of acme", "boss of acme", "alice of none", "root"):
            headers = _headers(name)
            with _server(sessions=[]) as client:
                path = template
                if "{profile_id}" in template:
                    path = template.format(**client.post("/api/profiles", json=_PROFILE, headers=headers).json())
                refused = client.request(method, path, json=body | {"tenant_id": "acme"}, headers=headers)
                said = client.request(method, path, json=body, headers=headers).json()
                session_id = said.get("session_id") or said.get("tunnel_id")
                if session_id is not None:
                    said = client.get(f"/api/sessions/{session_id}", headers=headers).json()
                made[name] = said["tenant_id"]
        row = {"method": method, "path": template, "body": body, "tenant_id": made}
        rows.append(row | {"refused": {"status": refused.status_code, "body": refused.json()}})
    for method, path, body in (("PATCH", f"/api/sessions/{IDS[0]}", {}), ("PUT", "/api/profiles/{profile_id}", {})):
        with _server() as client:
            made_profile = client.post("/api/profiles", json=_PROFILE, headers=_headers("alice of acme")).json()
            at = path.format(**made_profile) if "{" in path else path
            refused = client.request(method, at, json={"tenant_id": "globex"}, headers=_headers("alice of acme"))
        row = {"method": method, "path": path, "body": body, "tenant_id": None}
        rows.append(row | {"refused": {"status": refused.status_code, "body": refused.json()}})
    return rows


def _profiles() -> list[dict[str, Any]]:
    at = "/api/profiles/{profile_id}"
    doors: list[tuple[str, str, dict[str, Any] | None]] = [
        ("GET", at, None),
        ("PUT", at, {"name": "renamed"}),
        ("POST", f"{at}/connect", {}),
        ("DELETE", at, None),
    ]
    rows = []
    for visibility in ("private", "shared"):
        listed, answers = {}, {f"{method} {path}": dict[str, int | str]() for method, path, _ in doors}
        for name in ASKING:
            with _server(sessions=[]) as client:
                mine = _PROFILE | {"visibility": visibility}
                made = client.post("/api/profiles", json=mine, headers=_headers("alice of acme")).json()
                listed[name] = made in client.get("/api/profiles", headers=_headers(name)).json()
                for method, path, body in doors:
                    told = []
                    for profile_id in (made["profile_id"], "profile-0"):
                        at_this = path.replace("{profile_id}", profile_id)
                        answer = client.request(method, at_this, json=body, headers=_headers(name))
                        told.append((answer.status_code, answer.text.replace(profile_id, "*")))
                    answers[f"{method} {path}"][name] = _said(*told)
                client.delete(at.replace("{profile_id}", made["profile_id"]), headers=_headers("root"))
        rows.append({"visibility": visibility, "listed": listed, "answers": answers})
    return rows


def _logins() -> list[dict[str, Any]]:
    rows = []
    for name in ASKING:
        for event in ("open", "close"):
            with _server(sessions=[]) as client:
                opened = client.post("/api/pam-events", json=_LOGIN, headers=_headers("alice of acme")).json()
                answer = client.post("/api/pam-events", json=_LOGIN | {"event": event}, headers=_headers(name))
                there = client.get(f"/api/sessions/{opened['session_id']}", headers=_headers("root")).status_code == 200
            rows.append({"by": name, "event": event, "status": answer.status_code, "there": there})
    return rows


def _previous() -> dict[str, Any]:
    from provide.uterm.server.capture_state import CaptureStateStore
    from provide.uterm.server.config_schema_session import SessionDefinition

    ended = [
        _session(f"pam-alice-capture-{number}-10", visibility, "alice", "acme")
        for number, visibility in enumerate(("private", "operator", "public"), 1)
    ]
    now = time.time()

    async def seed() -> None:
        at = Path(os.environ["HOME"]) / "capture"
        store = CaptureStateStore(at, persist=False, keep_days=7, scrollback_lines=100)
        for number, one in enumerate(ended):
            store._clock = lambda number=number: now - number
            settings = {"socket_path": "/run/uterm-capture/s.sock"}
            definition = SessionDefinition(
                display_name="alice", connector_type="pty_capture", connector_config=settings, **one
            )
            store.track(definition, "i")
            await store.save_screen(definition.session_id, {"screen": "bye", "cols": 90, "rows": 30}, ["one"])
            await store.end(definition.session_id)

    asyncio.run(seed())
    people = {}
    for name in ASKING:
        with _server(sessions=[]) as client:
            path = "/api/previous-sessions"
            kept = client.get(path, headers=_headers(name)).json()["sessions"]
            answers: dict[str, dict[str, int | str]] = {}
            for method, body in (("GET", None), ("PATCH", {"visibility": "public"})):
                answers[method] = {}
                for session_id in [NOWHERE, *(str(one["session_id"]) for one in reversed(ended))]:
                    # Changed only by whoever may, whom the last one then says nothing new about.
                    answer = client.request(method, f"{path}/{session_id}", json=body, headers=_headers(name))
                    told = (answer.status_code, answer.text.replace(session_id, "*"))
                    if session_id == NOWHERE:
                        unknown = told
                    else:
                        answers[method][session_id] = _said(told, unknown)
        people[name] = {"listed": sorted(one["id"] for one in kept), "answers": answers}
        asyncio.run(seed())
    return {"ended": ended, "people": people}


def _approvals() -> dict[str, Any]:
    from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus

    waiting: dict[str, list[str]] = {
        "one": [IDS[0]],
        "public": [IDS[2]],
        "of no tenant": [IDS[3]],
        "both": [IDS[0], IDS[3]],
        "one and one that is gone": [IDS[0], "gone"],
        "gone": ["gone"],
    }

    def hold(store: Any) -> None:
        for request_id, session_ids in waiting.items():
            fanout = len(session_ids) > 1
            request = ApprovalRequest(
                id=request_id,
                worker_id="" if fanout else session_ids[0],
                submitter_id="alice",
                submitter_tenant_id="acme",
                command="reboot",
                status=ApprovalStatus.PENDING,
                created_at=time.time(),
                expires_at=time.time() + 60,
                is_fanout=fanout,
                worker_ids=tuple(session_ids) if fanout else (),
            )
            store.add(request)

    people = {}
    for name in ASKING:
        with _server() as client:
            hold(client.app.state.uterm_hub.approval_store)
            answer = client.get("/api/approvals", headers=_headers(name))
            sees = sorted(one["id"] for one in answer.json()) if answer.status_code == 200 else "refused"
            told: dict[str, Any] = {}
            for request_id in ["unknown", *waiting]:
                rejected = client.post(f"/api/approvals/{request_id}/reject", headers=_headers(name))
                told[request_id] = (rejected.status_code, rejected.text.replace(request_id, "*"))
        unknown = told.pop("unknown")
        rejects = {one: "refused" if said[0] == 403 else _said(said, unknown) for one, said in told.items()}
        people[name] = {"sees": sees, "rejects": rejects}
    return {"waiting": waiting, "people": people}


def _groups() -> dict[str, Any]:
    made = []
    for by in ("boss of acme", "boss of globex", "root"):
        for members in [[one] for one in [*IDS, NOWHERE]]:
            with _server() as client:
                body = {"name": "g", "worker_ids": members}
                answer = client.post("/api/fanout/groups", json=body, headers=_headers(by))
            row = {"by": by, "members": members, "status": answer.status_code}
            made.append(row | {"error": answer.json().get("error")})
    seen = {}
    for name in ("boss of acme", "ann of acme", "boss of globex", "ann of globex", "root"):
        with _server() as client:
            body = {"name": "g", "worker_ids": IDS[:1]}
            group_id = client.post("/api/fanout/groups", json=body, headers=_headers("boss of acme")).json()["group_id"]
            at = f"/api/fanout/groups/{group_id}"
            granted = client.post(f"{at}/grants", json={"grantee": "ann"}, headers=_headers("boss of acme"))
            assert granted.status_code == 204
            listed = client.get("/api/fanout/groups", headers=_headers(name)).json()
            sent = client.post(f"{at}/send", json={"data": "x"}, headers=_headers(name)).status_code
            grants = client.post(f"{at}/grants", json={"grantee": "eve"}, headers=_headers(name)).status_code
            deletes = client.delete(at, headers=_headers(name)).status_code
        seen[name] = {"lists": len(listed) == 1, "sends": sent, "grants": grants, "deletes": deletes}
    return {"made": made, "seen": seen}


def _leases() -> list[dict[str, Any]]:
    from provide.uterm.tunnel.token_hash import hash_token

    rows = []
    linked = [(name, True) for name in ("alice of globex", "boss of globex", "alice of none")]
    asking = [(name, False) for name in ("boss of acme", "alice of acme", "bob of acme", "root")]
    for held_by in ("boss of acme", "alice of globex"):
        for name, link in [(held_by, held_by == "alice of globex"), *asking, *linked]:
            session_id = IDS[0]
            with _server() as client, _worker(client, session_id):
                client.app.state.uterm_tunnel_tokens[session_id] = {"control_token_hash": hash_token(CONTROL_LINK)}
                cookie = {"cookie": f"uterm_tunnel_{session_id}={CONTROL_LINK}"}
                at = f"/worker/{session_id}/hijack"
                holder = _headers(held_by) | (cookie if held_by == "alice of globex" else {})
                lease = client.post(f"{at}/acquire", json={"lease_s": 60}, headers=holder)
                assert lease.status_code == 200, lease.text
                headers = _headers(name) | (cookie if link else {})
                answer = client.post(f"{at}/{lease.json()['hijack_id']}/release", headers=headers)
            row = {"held_by": held_by, "released_by": name, "link": link, "status": answer.status_code}
            if row not in rows:
                rows.append(row)
    return rows


def _connections() -> list[dict[str, Any]]:
    from provide.uterm.control_channel import ControlFrameDecoder

    rows = []
    for name in ("alice of acme", "alice of globex", "alice of none", "bob of acme"):
        with _server(max_connections_per_principal=1) as client:
            path = f"/ws/browser/{IDS[2]}/term"
            with client.websocket_connect(path, headers=_headers("alice of acme")) as first:
                list(ControlFrameDecoder().feed(first.receive_text()))
                rows.append(
                    {"first": "alice of acme", "second": name, "refused": "role" not in _hello(client, IDS[2], name)}
                )
    return rows


def _adhoc() -> dict[str, dict[str, str | None]]:
    said: dict[str, dict[str, str | None]] = {}
    for observers in (False, True):
        with _server(observers=observers) as client, _worker(client, "adhoc"):
            said[str(observers).lower()] = {name: _hello(client, "adhoc", name).get("role") for name in ASKING}
    return said


def corpus() -> dict[str, Any]:
    _check_that_none_is_missing()
    return {
        "people": PEOPLE,
        "sessions": SESSIONS,
        "doors": _doors(),
        "sockets": _sockets(),
        "lists": _lists(),
        "events": _events(),
        "frames": _frames(),
        "makes": _makes(),
        "profiles": _profiles(),
        "logins": _logins(),
        "approvals": _approvals(),
        "groups": _groups(),
        "leases": _leases(),
        "connections": _connections(),
        "adhoc": _adhoc(),
        # Last, as every server before it would list them.
        "previous": _previous(),
    }


def main() -> None:
    logging.disable(logging.CRITICAL)
    runtime = "provide.uterm.server.runtime.HostedSessionRuntime"
    with mock.patch(f"{runtime}.start", mock.AsyncMock()), mock.patch(f"{runtime}.restart", mock.AsyncMock()):
        rows = corpus()
    OUT.write_text(json.dumps(rows, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT.name}: {len(rows['doors'])} doors")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home:
        os.environ.update(HOME=home, XDG_CACHE_HOME=home, XDG_CONFIG_HOME=home, UTERM_DEV_TOKEN_PATH=f"{home}/token")
        main()
