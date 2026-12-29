#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what an HTTP caller can put in a request.

* ``tunnel_ttl``: ``POST /api/tunnels`` for each raw body. ``lifetime_s`` is how
  long the tunnel lives, or null when it was refused.
* ``quick_connect``: ``POST /api/connect`` for each payload. ``connector_config``
  is what the connector is given, which is the payload's own credential and not
  a placeholder. ``shown`` is the same config wherever the server prints it.
* ``shown_urls``: how a configured URL, a webhook's for one, appears in a log, an
  error or a listing. One that cannot be read appears as ``***`` alone.
* ``unusable``: requests an admin sends that no handler can use, against a
  server holding one stopped session, ``s1``. Each is answered with ``status``
  and ``detail`` and changes nothing: ``sessions`` is what exists afterwards.
  The rows answered 200 are the nearest ones that can be used. ``{group}`` in a
  path is a fan-out group that holds ``s1``, which stopped long ago.
* ``hijack_send_policy``: ``POST /worker/{id}/hijack/{hid}/send`` against an input
  policy that denies a command with ``rm`` in it, holds one with ``sudo`` and
  allows the rest. Each case is one lease held by ``alice`` and a list of steps:
  ``send`` types ``keys`` and has the route's ``status`` and ``answer`` (less the
  random and clock-dependent fields); ``approve`` and ``reject`` decide the
  request that is pending; ``retake`` replaces the lease with another. ``typed``
  is everything the worker got after the step.
* ``mode_changes``: the session's mode ``before``, whether a REST lease holds it
  (``hijacked``), and the request. ``session`` is the mode in the answer, ``hub``
  the one the worker's state has afterwards, and ``still_hijacked`` whether the
  lease lives on. Opening a session releases it, whichever route opens it.
* ``unanswerable``: reads that are in order, of a session with one screen, ``s1``.
  Nobody has looked at it yet. In the ``state`` ``policy fails`` the output policy
  gives no answer, so nothing may be shown; in ``watched by all`` as many watch
  the session as may, and a webhook, which reads the same way, is not registered.
  ``{lease}`` in a path is the REST lease of an operator.
* ``tunnel_links``: what the holder of a tunnel's link may do to a private session
  of ``alice``'s, ``s1``, when he signed in as ``who`` or, where that is empty, did
  not. ``statuses`` has the status of each of ``requests`` in turn, each asked of a
  server that nobody asked anything before; ``{lease}`` is the REST lease of an
  admin, ``s2`` a session like ``s1`` that has no tunnel. ``role`` is the one that a
  browser's socket gets in its ``hello``. Without a ``link`` the caller has his
  sign-in alone: for whatever is not the terminal's the answers are the same.
* ``ushell``: the same of a server whose ``s1`` and ``s2`` are ``ushell`` sessions of
  ``alice``'s that are public, with the ways to make one besides. Only an admin has
  to do with such a session, and he by who he is and not by a link. ``listed`` is
  what ``GET /api/sessions`` shows, ``profiles`` what ``GET /api/profiles`` does,
  where ``p1`` is a shared profile of ``alice``'s for a ``ushell``.
* ``cloudflare_tunnel``: the Cloudflare worker's own ``POST /api/tunnels`` for
  each raw body. ``tags`` is what the created tunnel holds, or null when it was
  refused.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_security_requests_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import tempfile
import time
from contextlib import AsyncExitStack, contextmanager, suppress
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest import mock

from starlette.websockets import WebSocketDisconnect

if TYPE_CHECKING:
    from collections.abc import Iterator

OUT = Path(__file__).with_name("security_requests_golden.json")

ADMIN = {"x-uterm-principal": "alice", "x-uterm-role": "admin", "content-type": "application/json"}
NOW = 1_700_000_000.0

# (name, raw body).
TUNNEL_TTLS: list[tuple[str, str]] = [
    ("absent", "{}"),
    ("null", '{"ttl_s": null}'),
    ("in range", '{"ttl_s": 900}'),
    ("below the floor", '{"ttl_s": 1}'),
    ("negative", '{"ttl_s": -900}'),
    ("above the ceiling", '{"ttl_s": 1000000000}'),
    ("a fraction", '{"ttl_s": 900.9}'),
    ("a number as text", '{"ttl_s": "900"}'),
    ("words", '{"ttl_s": "soon"}'),
    ("empty text", '{"ttl_s": ""}'),
    ("a fraction as text", '{"ttl_s": "900.9"}'),
    ("a boolean", '{"ttl_s": true}'),
    ("a list", '{"ttl_s": [900]}'),
    ("an object", '{"ttl_s": {}}'),
    ("past the largest double", '{"ttl_s": 1e999}'),
]

QUICK_CONNECTS: list[tuple[str, dict[str, Any]]] = [
    (
        "an ssh password",
        {"connector_type": "ssh", "host": "93.184.216.34", "username": "alice", "password": "hunter2"},
    ),
    (
        "every ssh credential",
        {
            "connector_type": "ssh",
            "host": "93.184.216.34",
            "passphrase": "a",
            "secret": "b",
            "token": "c",
            "client_key": "d",
            "client_keys": ["e", "f"],
            "client_key_data": "g",
        },
    ),
    (
        "a websocket url with credentials in it",
        {"connector_type": "websocket", "url": "wss://user:pw@93.184.216.34:8443/feed?token=x#frag"},
    ),
    (
        "a websocket url without any",
        {"connector_type": "websocket", "url": "wss://93.184.216.34/feed"},
    ),
]


FANOUT = "/api/fanout/groups"
# "{group}" is a group that holds "s1".
SEND = f"{FANOUT}/{{group}}/send"
GRANTS = f"{FANOUT}/{{group}}/grants"
WATCH = "/api/sessions/s1/events/watch?timeout_ms=100"
STREAM = "/api/sessions/s1/events/stream"

# The fields of a fan-out group, of input sent to one and of a grant, each with
# values that are not what the field holds.
_NOT_TEXT = {"null": "null", "a number": "5", "a list": '["x"]', "an object": "{}"}
_NOT_WHOLE = {"words": '"soon"', "a list": "[]", "a boolean": "true", "not a number": "NaN", "infinite": "1e999"}


def _shown(value: Any) -> str:
    """*value* as a row's name has it: a long text by its length."""
    if isinstance(value, list):
        return "a list of " + (", ".join(map(_shown, value)) or "nothing")
    return f"{len(value)} characters" if isinstance(value, str) and len(value) > 20 else json.dumps(value)


def _group(field: str, value: str) -> str:
    """A new group with *field* as *value*, which is JSON; the others are good."""
    named = {"worker_ids": '["s1"]', "name": '"g"', field: value}
    return "{" + ", ".join(f'"{key}": {of}' for key, of in named.items()) + "}"


FANOUT_FIELDS: list[tuple[str, str, str, str | None]] = [
    *(
        (f"a fan-out {field} that is {kind}", "POST", FANOUT, _group(field, value))
        for field, values in {
            "name": _NOT_TEXT,
            "mode": {**_NOT_TEXT, "no mode": '"both"'},
            "stop_on_first_error": {"null": "null", "a number": "1", "text": '"yes"'},
            "error_pattern": {"a number": "5", "a boolean": "true", "a list": '["x"]', "an object": "{}"},
            "quiesce_ms": {**_NOT_WHOLE, "past 64 bits": "9223372036854775808"},
            "max_response_ms": {**_NOT_WHOLE, "past 64 bits": "9223372036854775808"},
            "divergence_threshold": {**_NOT_WHOLE, "negative infinity": "-Infinity"},
        }.items()
        for kind, value in values.items()
    ),
    *(
        (f"fan-out input with a {field} that is {kind}", "POST", SEND, f'{{"data": "ls", "{field}": {value}}}')
        for field in ("quiesce_ms", "max_response_ms")
        for kind, value in _NOT_WHOLE.items()
    ),
    *(
        (f"a fan-out grantee that is {kind}", "POST", GRANTS, f'{{"grantee": {value}}}')
        for kind, value in _NOT_TEXT.items()
    ),
    *(
        (f"a fan-out {field} of {_shown(value)}", "POST", FANOUT, _group(field, json.dumps(value)))
        for field, value in (
            *((field, value) for field in ("quiesce_ms", "max_response_ms") for value in (-1, 0, 600_000, 600_001)),
            *(("divergence_threshold", value) for value in (-0.01, 0, 1, 1.01)),
            *(("name", "é" * length) for length in (200, 201)),
            *(("worker_ids", ids) for ids in ([], [""], ["s1", "../s1"], ["s1\n"], ["é" * 100], ["é" * 101])),
        )
    ),
    *(
        (f"fan-out input with a {field} of {value}", "POST", SEND, json.dumps({"data": "ls", field: value}))
        for field in ("quiesce_ms", "max_response_ms")
        for value in (-1, 600_001)
    ),
    *(
        (f"a fan-out grantee of {length} characters", "POST", GRANTS, json.dumps({"grantee": "é" * length}))
        for length in (1024, 1025)
    ),
    (
        "a fan-out group with every field",
        "POST",
        FANOUT,
        (
            '{"worker_ids": ["s1"], "name": "x", "mode": "sequential", "stop_on_first_error": true, "error_pattern": "E", '
            '"quiesce_ms": 1, "max_response_ms": 2, "divergence_threshold": 0.5}'
        ),
    ),
    (
        "a fan-out group with null for what is optional",
        "POST",
        FANOUT,
        (
            '{"name": "g", "worker_ids": ["s1"], "error_pattern": null, "quiesce_ms": null, "max_response_ms": null, '
            '"divergence_threshold": null}'
        ),
    ),
    (
        "a fan-out group with numbers as text",
        "POST",
        FANOUT,
        '{"name": "g", "worker_ids": ["s1"], "quiesce_ms": "1", "max_response_ms": "2", "divergence_threshold": "0.5"}',
    ),
]


# (name, method, path, raw body).
UNUSABLE: list[tuple[str, str, str, str | None]] = [
    ("a watch pattern", "GET", f"{WATCH}&pattern=a%7Cb", None),
    ("a watch pattern with an open group", "GET", f"{WATCH}&pattern=(", None),
    ("a watch pattern with an open class", "GET", f"{WATCH}&pattern=%5B", None),
    ("a watch pattern that backtracks forever", "GET", f"{WATCH}&pattern=(a%2B)%2B%24", None),
    ("a stream pattern with an open group", "GET", f"{STREAM}?pattern=(", None),
    ("a stream pattern that backtracks forever", "GET", f"{STREAM}?pattern=(a%2B)%2B%24", None),
    ("a fan-out group that is a list", "POST", FANOUT, "[]"),
    ("a fan-out group that is null", "POST", FANOUT, "null"),
    ("a fan-out group that is text", "POST", FANOUT, '"x"'),
    ("a fan-out group that is not JSON", "POST", FANOUT, "{"),
    ("a bulk delete with an empty list for a filter", "DELETE", "/api/sessions", '{"filter": []}'),
    ("a bulk delete with a list for a filter", "DELETE", "/api/sessions", '{"filter": ["stopped"]}'),
    ("a bulk delete with a null filter", "DELETE", "/api/sessions", '{"filter": null}'),
    ("a bulk delete with text for a filter", "DELETE", "/api/sessions", '{"filter": "stopped"}'),
    ("a bulk delete that matches nothing", "DELETE", "/api/sessions", '{"filter": {"state": "error"}}'),
    ("a session with nothing in it", "POST", "/api/sessions", "{}"),
    ("a session with a null id", "POST", "/api/sessions", '{"session_id": null}'),
    ("a session id with a newline after it", "POST", "/api/sessions", '{"session_id": "s2\\n"}'),
    ("a session id with a newline in it", "POST", "/api/sessions", '{"session_id": "s2\\ns3"}'),
    ("a profile port in words", "POST", "/api/profiles", '{"port": "ssh"}'),
    ("a profile port that is a list", "POST", "/api/profiles", '{"port": [22]}'),
    ("a profile port that is a boolean", "POST", "/api/profiles", '{"port": true}'),
    ("a profile port as text", "POST", "/api/profiles", '{"port": "22"}'),
    ("a profile visibility that does not exist", "POST", "/api/profiles", '{"visibility": "public"}'),
    ("a key lifetime in words", "POST", "/api/keys", '{"name": "k", "scopes": ["viewer"], "expires_in_s": "soon"}'),
    ("a key lifetime that is a list", "POST", "/api/keys", '{"name": "k", "scopes": ["viewer"], "expires_in_s": []}'),
    (
        "a key lifetime that is a boolean",
        "POST",
        "/api/keys",
        '{"name": "k", "scopes": ["viewer"], "expires_in_s": true}',
    ),
    ("a key lifetime too short", "POST", "/api/keys", '{"name": "k", "scopes": ["viewer"], "expires_in_s": 59}'),
    ("a key lifetime as text", "POST", "/api/keys", '{"name": "k", "scopes": ["viewer"], "expires_in_s": "60"}'),
    ("a connector config that is null", "POST", "/api/sessions", '{"session_id": "s2", "connector_config": null}'),
    ("a connector config changed to null", "PATCH", "/api/sessions/s1", '{"connector_config": null}'),
    (
        "a connector config that is a list of pairs",
        "POST",
        "/api/sessions",
        '{"session_id": "s2", "connector_config": [["host", "x"]]}',
    ),
    (
        "a connector config changed to a list of pairs",
        "PATCH",
        "/api/sessions/s1",
        '{"connector_config": [["host", "x"]]}',
    ),
    ("a session whose input mode is a list", "POST", "/api/sessions", '{"session_id": "s2", "input_mode": ["open"]}'),
    ("input mode changed to a list", "PATCH", "/api/sessions/s1", '{"input_mode": ["open"]}'),
    ("a session whose input mode is an object", "POST", "/api/sessions", '{"session_id": "s2", "input_mode": {}}'),
    ("input mode changed to an object", "PATCH", "/api/sessions/s1", '{"input_mode": {}}'),
    ("a session whose input mode is null", "POST", "/api/sessions", '{"session_id": "s2", "input_mode": null}'),
    ("input mode changed to null", "PATCH", "/api/sessions/s1", '{"input_mode": null}'),
    ("a session whose input mode is a number", "POST", "/api/sessions", '{"session_id": "s2", "input_mode": 1}'),
    ("input mode changed to a number", "PATCH", "/api/sessions/s1", '{"input_mode": 1}'),
    (
        "a session whose input mode is a word it does not have",
        "POST",
        "/api/sessions",
        '{"session_id": "s2", "input_mode": "none"}',
    ),
    ("input mode changed to a word it does not have", "PATCH", "/api/sessions/s1", '{"input_mode": "none"}'),
    (
        "a session whose visibility is a list",
        "POST",
        "/api/sessions",
        '{"session_id": "s2", "visibility": ["private"]}',
    ),
    ("visibility changed to a list", "PATCH", "/api/sessions/s1", '{"visibility": ["private"]}'),
    ("a session whose visibility is an object", "POST", "/api/sessions", '{"session_id": "s2", "visibility": {}}'),
    ("visibility changed to an object", "PATCH", "/api/sessions/s1", '{"visibility": {}}'),
    ("a session whose visibility is null", "POST", "/api/sessions", '{"session_id": "s2", "visibility": null}'),
    ("visibility changed to null", "PATCH", "/api/sessions/s1", '{"visibility": null}'),
    ("a session whose visibility is a number", "POST", "/api/sessions", '{"session_id": "s2", "visibility": 1}'),
    ("visibility changed to a number", "PATCH", "/api/sessions/s1", '{"visibility": 1}'),
    (
        "a session whose visibility is a word it does not have",
        "POST",
        "/api/sessions",
        '{"session_id": "s2", "visibility": "none"}',
    ),
    ("visibility changed to a word it does not have", "PATCH", "/api/sessions/s1", '{"visibility": "none"}'),
    ("a connector config that is text", "POST", "/api/sessions", '{"session_id": "s2", "connector_config": "x"}'),
    ("a connector config changed to text", "PATCH", "/api/sessions/s1", '{"connector_config": "x"}'),
    ("tags that are null", "POST", "/api/sessions", '{"session_id": "s2", "tags": null}'),
    ("tags changed to null", "PATCH", "/api/sessions/s1", '{"tags": null}'),
    ("tags that are text", "POST", "/api/sessions", '{"session_id": "s2", "tags": "ops"}'),
    ("tags changed to text", "PATCH", "/api/sessions/s1", '{"tags": "ops"}'),
    ("tags that are a list of numbers", "POST", "/api/sessions", '{"session_id": "s2", "tags": [1]}'),
    ("tags changed to a list of numbers", "PATCH", "/api/sessions/s1", '{"tags": [1]}'),
    ("tags that are an object", "POST", "/api/sessions", '{"session_id": "s2", "tags": {"ops": 1}}'),
    ("tags changed to an object", "PATCH", "/api/sessions/s1", '{"tags": {"ops": 1}}'),
    ("a bulk delete by an age that is NaN", "DELETE", "/api/sessions", '{"filter": {"older_than_s": NaN}}'),
    ("a bulk delete by an age that is NaN as text", "DELETE", "/api/sessions", '{"filter": {"older_than_s": "nan"}}'),
    ("a bulk delete by an age that is infinite", "DELETE", "/api/sessions", '{"filter": {"older_than_s": Infinity}}'),
    (
        "a bulk delete by an age that is past the largest double",
        "DELETE",
        "/api/sessions",
        '{"filter": {"older_than_s": 1e999}}',
    ),
    ("a bulk delete by an age that is in words", "DELETE", "/api/sessions", '{"filter": {"older_than_s": "old"}}'),
    ("a bulk delete by an age that is a list", "DELETE", "/api/sessions", '{"filter": {"older_than_s": [60]}}'),
    ("a bulk delete by an age that is a boolean", "DELETE", "/api/sessions", '{"filter": {"older_than_s": true}}'),
    ("fan-out members that are null", "POST", FANOUT, '{"worker_ids": null}'),
    ("fan-out members that are text", "POST", FANOUT, '{"worker_ids": "s1"}'),
    ("fan-out members that are an object", "POST", FANOUT, '{"worker_ids": {"s1": 1}}'),
    ("fan-out members that are a list of numbers", "POST", FANOUT, '{"worker_ids": [1]}'),
    ("fan-out members that are a list of lists", "POST", FANOUT, '{"worker_ids": [["s1"]]}'),
    ("fan-out input that is null", "POST", SEND, '{"data": null}'),
    ("fan-out input that is a number", "POST", SEND, '{"data": 5}'),
    ("fan-out input that is a list", "POST", SEND, '{"data": ["ls"]}'),
    ("fan-out input that is text", "POST", SEND, '{"data": "ls"}'),
    *FANOUT_FIELDS,
    # Last: this one deletes "s1".
    (
        "a bulk delete by an age that is a number as text",
        "DELETE",
        "/api/sessions",
        '{"filter": {"older_than_s": "60"}}',
    ),
]


# (name, steps); a step is an action and, for "send", its keys.
HIJACK_SENDS: list[tuple[str, list[tuple[str, str]]]] = [
    ("allowed", [("send", "ls\r")]),
    ("denied", [("send", "rm -rf /\n"), ("send", "ls\n")]),
    ("one part of it denied", [("send", "ls; rm x\n")]),
    ("denied before the line is complete", [("send", "rm")]),
    ("a command in pieces", [("send", "r"), ("send", "m"), ("send", " x\n"), ("send", "l"), ("send", "s\n")]),
    ("approved", [("send", "ls; sudo id\n"), ("send", "ls\n"), ("approve", ""), ("send", "ls\n")]),
    ("rejected", [("send", "sudo id\n"), ("reject", ""), ("send", "ls\n")]),
    ("approved for a lease that is gone", [("send", "sudo id\n"), ("retake", ""), ("approve", ""), ("send", "ls\n")]),
]


class _InputPolicy:
    async def intercept_input(self, data: str, _context: Any) -> Any:
        from provide.uterm.server.bridge.hub import PolicyDecision

        action: Any = "deny" if "rm" in data else "hold" if "sudo" in data else "allow"
        return PolicyDecision(action=action)


async def _hijack_send_case(name: str, steps: list[tuple[str, str]]) -> dict[str, Any]:
    from fastapi import Request
    from fastapi.responses import JSONResponse

    from provide.uterm.control_channel import ControlFrameDecoder
    from provide.uterm.server.bridge.hub import PolicyDecision, TermHub
    from provide.uterm.server.bridge.identity import Principal
    from provide.uterm.server.bridge.models import HijackSendRequest, HijackSession
    from provide.uterm.server.bridge.routes.rest import _hijack_send

    hub = TermHub(policy_gate=_InputPolicy())
    worker = mock.AsyncMock()
    await hub.register_worker("w1", worker)
    state: Any = hub.registry.get("w1")
    alice = Principal(subject_id="alice", roles=frozenset({"operator"}))
    request = Request({"type": "http", "headers": [], "state": {"uterm_principal": alice}})
    hijack_id = "h1"
    state.hijack_session = HijackSession(hijack_id, "alice", time.monotonic() + 60)
    played = []
    for action, keys in steps:
        step: dict[str, Any] = {"action": action}
        if action == "send":
            answer = await _hijack_send(hub, request, "w1", hijack_id, HijackSendRequest(keys=keys))
            refused = isinstance(answer, JSONResponse)
            body = json.loads(bytes(answer.body)) if refused else answer
            shown = {key: body[key] for key in ("ok", "status", "error", "sent") if key in body}
            step |= {"keys": keys, "status": answer.status_code if refused else 200, "answer": shown}
        elif action == "retake":
            hijack_id = "h2"
            state.hijack_session = HijackSession(hijack_id, "alice", time.monotonic() + 60)
        else:
            (pending,) = hub.approval_store.pending()
            decision = PolicyDecision(action="allow" if action == "approve" else "deny")
            delivered, detail = await hub.resolve_approval("w1", pending.id, decision, pending.command)
            step |= {"delivered": delivered, "detail": detail}
        received = [e for c in worker.send_text.await_args_list for e in ControlFrameDecoder().feed(c.args[0])]
        step["typed"] = "".join(event.data for event in received if hasattr(event, "data"))
        played.append(step)
    return {"name": name, "steps": played}


def _unusable_case(client: Any, group: str, name: str, method: str, path: str, body: str | None) -> dict[str, Any]:
    # A key belongs to its creator's tenant, and there is none for an admin without one.
    headers = {**ADMIN, **({"x-uterm-tenant": "acme"} if path == "/api/keys" else {})}
    response = client.request(method, path.format(group=group), content=body, headers=headers)
    return {
        "name": name,
        "method": method,
        "path": path,
        "body": body,
        "status": response.status_code,
        "detail": response.json().get("detail") if response.status_code >= 400 else None,
        "sessions": [session["session_id"] for session in client.get("/api/sessions", headers=ADMIN).json()],
    }


# (name, raw body).
CLOUDFLARE_TUNNELS: list[tuple[str, str]] = [
    ("an object", '{"tags": ["ops"]}'),
    ("nothing", ""),
    ("not JSON", "{"),
    ("a list", "[]"),
    ("null", "null"),
    ("text", '"x"'),
    ("a number", "5"),
    ("tags that are null", '{"tags": null}'),
    ("tags that are text", '{"tags": "ops"}'),
    ("tags that are a number", '{"tags": 5}'),
    ("tags that are a list of numbers", '{"tags": [1]}'),
]


async def _cloudflare_tunnel_case(name: str, body: str) -> dict[str, Any]:
    from provide.uterm.cloudflare.api._tunnel_api import handle_tunnels

    kv = mock.Mock(put=mock.AsyncMock())
    parts = [mock.Mock(done=False, value=mock.Mock(to_py=body.encode)), mock.Mock(done=True)]
    stream = mock.Mock(getReader=lambda: mock.Mock(read=mock.AsyncMock(side_effect=parts)))
    request = mock.Mock(method="POST", url="https://uterm.example/api/tunnels", headers={}, body=stream)
    response: Any = await handle_tunnels(request, mock.Mock(SESSION_REGISTRY=kv))
    return {
        "name": name,
        "body": body,
        "status": response.status,
        "error": json.loads(response.body).get("error"),
        "tags": json.loads(kv.put.await_args.args[1])["tags"] if kv.put.await_args else None,
    }


def _tunnel_case(client: Any, name: str, body: str) -> dict[str, Any]:
    with mock.patch("provide.uterm.server.routes.tunnels.time.time", return_value=NOW):
        response = client.post("/api/tunnels", content=body, headers=ADMIN)
    answer = response.json()
    return {
        "name": name,
        "body": body,
        "status": response.status_code,
        "detail": answer.get("detail"),
        "lifetime_s": answer["expires_at"] - NOW if response.status_code == 200 else None,
    }


def _connect_case(client: Any, name: str, payload: dict[str, Any]) -> dict[str, Any]:
    from provide.uterm.server.connector_secrets import masked_connector_config

    created = mock.AsyncMock(side_effect=client.app.state.uterm_registry.create_session)
    with mock.patch.object(client.app.state.uterm_registry, "create_session", created):
        response = client.post("/api/connect", json=payload, headers=ADMIN)
    assert response.status_code == 200, response.text
    config = created.await_args.args[0]["connector_config"]
    return {
        "name": name,
        "payload": payload,
        "connector_config": config,
        "shown": masked_connector_config(config),
    }


CREDENTIAL = "hunter2"  # pragma: allowlist secret
# It stands for a credential in each place one may be. None of it is shown.
SHOWN_URLS = [
    "https://example.com/hook",
    "https://example.com:8443/hook",
    "https://@example.com/hook",
    f"https://user:{CREDENTIAL}@example.com/hook",
    f"https://{CREDENTIAL}@example.com:8443/hook",
    f"https://user@{CREDENTIAL}@example.com/hook",
    f"https://example.com/hook?key={CREDENTIAL}",
    f"https://example.com/hook#{CREDENTIAL}",
    f"wss://user:{CREDENTIAL}@[::1]:9/s?key={CREDENTIAL}#{CREDENTIAL}",
    f"https://user:{CREDENTIAL}/2@example.com/hook",
    f"https://user:{CREDENTIAL}@example.com:99999/hook",
    f"https://user:{CREDENTIAL}@[::1/hook",
    # What precedes the slash (or ? or #) is a port, or a host.
    f"https://user:12/{CREDENTIAL}@example.com/hook",
    f"https://user:12?{CREDENTIAL}@example.com/hook",
    f"https://user:12#{CREDENTIAL}@example.com/hook",
    f"https://user:/{CREDENTIAL}@example.com/hook",
    f"https://{CREDENTIAL}/x:y@example.com/hook",
    f"https://user:x@{CREDENTIAL}/y@example.com/hook",
    f"https://[::1]:8080/{CREDENTIAL}@example.com/hook",
    # A path that has one of its own cannot be told from that.
    "https://example.com/@channel",
    "https://example.com/%40channel",
]


def _shown_url_case(url: str) -> dict[str, str]:
    from provide.uterm.server.connector_secrets import display_url

    return {"url": url, "shown": display_url(url)}


def _mode_case(client: Any, method: str, path: str, before: Any, mode: str, *, hijacked: bool) -> dict[str, Any]:
    from provide.uterm.server.bridge.models import HijackSession

    hub = client.app.state.uterm_hub
    client.portal.call(hub.register_worker, "s1", mock.AsyncMock())
    client.app.state.uterm_registry._sessions["s1"].input_mode = before
    state = hub.registry.get("s1")
    state.input_mode = before
    state.hijack_session = HijackSession("h1", "alice", time.monotonic() + 60) if hijacked else None
    body = {"input_mode": mode}
    response = client.request(method, path, json=body, headers=ADMIN)
    assert response.status_code == 200
    return {
        "method": method,
        "path": path,
        "body": body,
        "before": before,
        "hijacked": hijacked,
        "session": response.json()["input_mode"],
        "hub": state.input_mode,
        "still_hijacked": state.hijack_session is not None,
    }


def _mode_cases(client: Any) -> list[dict[str, Any]]:
    with client:
        assert client.post("/api/sessions", json={"session_id": "s1"}, headers=ADMIN).status_code == 200
        return [
            _mode_case(client, method, path, before, mode, hijacked=hijacked)
            for method, path in (("PATCH", "/api/sessions/s1"), ("POST", "/api/sessions/s1/mode"))
            for before, mode in (("hijack", "open"), ("open", "hijack"), ("hijack", "hijack"))
            for hijacked in (True, False)
        ]


#: (state, method, path, raw body).
UNANSWERABLE: list[tuple[str, str, str, str | None]] = [
    ("plain", "POST", "/api/sessions/s1/annotate", '{"label": "deploy"}'),
    ("policy fails", "GET", "/api/sessions/s1/snapshot", None),
    ("policy fails", "GET", "/api/sessions/s1/events", None),
    ("policy fails", "GET", "/worker/s1/hijack/{lease}/snapshot", None),
    ("policy fails", "GET", "/worker/s1/hijack/{lease}/events", None),
    ("watched by all", "GET", WATCH, None),
    ("watched by all", "GET", STREAM, None),
    ("watched by all", "POST", "/api/sessions/s1/webhooks", '{"url": "https://8.8.8.8/hook"}'),
]


class _FailingPolicy:
    async def get_redaction_rules(self, _context: Any) -> list[Any]:
        raise ConnectionError("no answer")


def _unanswerable_case(home: str, state: str, method: str, path: str, body: str | None) -> dict[str, Any]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app
    from provide.uterm.server.models import SessionDefinition

    config = _config(home)
    config.sessions = [SessionDefinition(session_id="s1", connector_type="shell", auto_start=False)]
    app = create_server_app(config, api_only=True)
    hub = app.state.uterm_hub
    watchers = AsyncExitStack()

    async def arrange() -> None:
        await hub.register_worker("s1", mock.AsyncMock())
        await hub.commit_snapshot_event("s1", {"type": "snapshot", "screen": "$ ", "ts": NOW})

    async def watched_by_all() -> None:
        for _ in range(hub.event_bus._max_subscribers_per_worker):
            await watchers.enter_async_context(hub.event_bus.watch("s1"))

    with TestClient(app, raise_server_exceptions=False) as client:
        assert client.portal is not None
        client.portal.call(arrange)
        lease = client.post("/worker/s1/hijack/acquire", json={"owner": "o", "lease_s": 60}, headers=ADMIN).json()
        if state == "policy fails":
            hub._output_policy_gate = _FailingPolicy()
        if state == "watched by all":
            client.portal.call(watched_by_all)
        answer = client.request(method, path.format(lease=lease["hijack_id"]), content=body, headers=ADMIN)
        hooks = client.get("/api/sessions/s1/webhooks", headers=ADMIN).json()["webhooks"]
        client.portal.call(watchers.aclose)
    assert hooks == []
    return {
        "state": state,
        "method": method,
        "path": path,
        "body": body,
        "status": answer.status_code,
        "detail": answer.json().get("detail"),
    }


# Who asks: the owner, whose role is that of an operator, an admin and strangers.
LINK_CALLERS: list[dict[str, str]] = [
    {},
    {"x-uterm-principal": "bob", "x-uterm-role": "viewer"},
    {"x-uterm-principal": "bob", "x-uterm-role": "operator"},
    {"x-uterm-principal": "alice", "x-uterm-role": "operator"},
    {"x-uterm-principal": "carol", "x-uterm-role": "admin"},
]
LINK_REQUESTS: list[tuple[str, str, Any]] = [
    *(("GET", f"/api/sessions/s1{path}", None) for path in ("", "/snapshot", "/events", "/recording")),
    ("GET", "/api/sessions/s2", None),
    ("POST", "/api/sessions/s1/mode", {"input_mode": "open"}),
    ("POST", "/worker/s1/hijack/acquire", {"owner": "me"}),
    ("POST", "/worker/s1/hijack/{lease}/release", {}),
    ("PATCH", "/api/sessions/s1", {"visibility": "public"}),
    ("PATCH", "/api/sessions/s1", {"owner": "bob"}),
    ("DELETE", "/api/sessions/s1", None),
    *(("POST", f"/api/sessions/s1/{what}", {}) for what in ("connect", "disconnect", "restart", "clear", "analyze")),
    ("POST", "/api/sessions/s1/annotate", {"label": "x"}),
    ("GET", "/api/sessions/s1/webhooks", None),
    ("POST", "/api/sessions/s1/webhooks", {"url": "https://8.8.8.8/hook"}),
    ("DELETE", "/api/sessions/s1/webhooks/w1", None),
    ("POST", "/api/sessions/s1/viewers/revoke", None),
    ("POST", "/api/tunnels/s1/tokens/rotate", {}),
    ("DELETE", "/api/tunnels/s1/tokens", None),
]
USHELL_REQUESTS: list[tuple[str, str, Any]] = [
    *LINK_REQUESTS,
    ("GET", WATCH, None),
    ("GET", "/worker/s1/hijack/{lease}/snapshot", None),
    ("GET", "/worker/s1/hijack/{lease}/events", None),
    ("POST", "/worker/s1/hijack/{lease}/send", {"keys": "help\r"}),
    ("POST", "/worker/s1/hijack/{lease}/step", {}),
    ("POST", "/worker/s1/hijack/{lease}/heartbeat", {}),
    ("POST", "/worker/s1/input_mode", {"input_mode": "open"}),
    ("POST", FANOUT, {"name": "g", "worker_ids": ["s1"]}),
    ("POST", "/api/sessions", {"session_id": "s3", "connector_type": "ushell"}),
    ("POST", "/api/connect", {"connector_type": "ushell"}),
    ("POST", "/api/connect", {"connector_type": " ushell "}),
    ("POST", "/api/profiles", {"name": "x", "connector_type": "ushell"}),
    ("GET", "/api/profiles/p1", None),
    ("PUT", "/api/profiles/p1", {"name": "y"}),
    ("POST", "/api/profiles/p1/connect", {}),
    ("DELETE", "/api/profiles/p1", None),
]


@contextmanager
def _tunnelled(home: str, kind: str) -> Iterator[Any]:
    """A server with a session that is shared by a tunnel, and with a worker."""
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app
    from provide.uterm.server.models import SessionDefinition
    from provide.uterm.server.profiles import ConnectionProfile
    from provide.uterm.tunnel.token_hash import hash_token

    config = _config(home)
    config.profiles.directory = Path(tempfile.mkdtemp(dir=home))
    visibility = "public" if kind == "ushell" else "private"
    session = {"connector_type": kind, "auto_start": False, "owner": "alice", "visibility": visibility}
    config.sessions = [SessionDefinition(session_id=one, **session) for one in ("s1", "s2")]
    app = create_server_app(config, api_only=True)
    app.state.uterm_tunnel_tokens["s1"] = {f"{link}_token_hash": hash_token(link) for link in ("share", "control")}
    with TestClient(app, raise_server_exceptions=False) as client:
        assert client.portal is not None
        client.portal.call(app.state.uterm_hub.register_worker, "s1", mock.AsyncMock())
        if kind == "ushell":
            profile = ConnectionProfile(
                profile_id="p1",
                owner="alice",
                name="hers",
                connector_type=kind,
                visibility="shared",
                created_at=NOW,
                updated_at=NOW,
            )
            client.portal.call(app.state.uterm_profile_store.create_profile, profile)
        yield client


def _link_case(home: str, link: str | None, who: dict[str, str], kind: str = "shell") -> dict[str, Any]:
    from provide.uterm.client import connect_test_ws

    headers = {**who, **({"cookie": f"uterm_tunnel_s1={link}"} if link else {})}
    statuses = []
    for method, path, body in USHELL_REQUESTS if kind == "ushell" else LINK_REQUESTS:
        with _tunnelled(home, kind) as client:
            lease = None
            if "{lease}" in path:
                lease = client.post("/worker/s1/hijack/acquire", json={}, headers=ADMIN).json()["hijack_id"]
            asked = path.format(lease=lease)
            statuses.append(client.request(method, asked, json=body, headers=headers).status_code)
    role = None
    with (
        _tunnelled(home, kind) as client,
        suppress(WebSocketDisconnect),
        connect_test_ws(client, "/ws/browser/s1/term", headers=headers) as socket,
    ):
        role = socket.receive_json()["role"]
    case = {"link": link, "who": who, "role": role, "statuses": statuses}
    if kind != "ushell":
        return case
    with _tunnelled(home, kind) as client:
        shown = {what: client.get(f"/api/{what}", headers=headers) for what in ("sessions", "profiles")}
    return {
        **case,
        "listed": sorted(one["session_id"] for one in shown["sessions"].json())
        if shown["sessions"].is_success
        else None,
        "profiles": [one["profile_id"] for one in shown["profiles"].json()] if shown["profiles"].is_success else None,
    }


def _link_cases(home: str) -> dict[str, Any]:
    links = ("share", "control", None)
    return {
        "requests": [{"method": method, "path": path, "body": body} for method, path, body in LINK_REQUESTS],
        "cases": [_link_case(home, link, who) for link in links for who in LINK_CALLERS],
    }


def _ushell_cases(home: str) -> dict[str, Any]:
    with mock.patch("provide.uterm.server.runtime.HostedSessionRuntime.start", mock.AsyncMock()):
        cases = [_link_case(home, link, who, "ushell") for link in ("share", "control", None) for who in LINK_CALLERS]
    return {
        "requests": [{"method": method, "path": path, "body": body} for method, path, body in USHELL_REQUESTS],
        "cases": cases,
    }


def _config(home: str) -> Any:
    from provide.uterm.server import default_server_config

    config = default_server_config()
    config.sessions = []
    config.auth.api_keys_enabled = True
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.profiles.directory = Path(home) / "profiles"
    config.recording.directory = Path(home) / "recordings"
    return config


def _corpus(home: str) -> dict[str, Any]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app

    client = TestClient(create_server_app(_config(home), api_only=True), raise_server_exceptions=False)
    # No connector is ever built: what is recorded is what one would be given.
    with mock.patch("provide.uterm.server.runtime.HostedSessionRuntime.start", mock.AsyncMock()):
        assert client.post("/api/sessions", json={"session_id": "s1"}, headers=ADMIN).status_code == 200
        # It stopped long ago, so an age filter that lets everything through deletes it.
        client.app.state.uterm_registry._runtimes["s1"]._stopped_at = 1.0  # type: ignore[attr-defined]
        group = client.post(FANOUT, json={"name": "g", "worker_ids": ["s1"]}, headers=ADMIN).json()["group_id"]
        return {
            "hijack_send_policy": [asyncio.run(_hijack_send_case(*case)) for case in HIJACK_SENDS],
            "cloudflare_tunnel": [asyncio.run(_cloudflare_tunnel_case(*case)) for case in CLOUDFLARE_TUNNELS],
            "unanswerable": [_unanswerable_case(home, *case) for case in UNANSWERABLE],
            "tunnel_links": _link_cases(home),
            "ushell": _ushell_cases(home),
            "unusable": [_unusable_case(client, group, *case) for case in UNUSABLE],
            "tunnel_ttl": [_tunnel_case(client, *case) for case in TUNNEL_TTLS],
            "quick_connect": [_connect_case(client, *case) for case in QUICK_CONNECTS],
            "shown_urls": [_shown_url_case(url) for url in SHOWN_URLS],
            "mode_changes": _mode_cases(client),
        }


def main() -> None:
    with tempfile.TemporaryDirectory() as home:
        # The server writes under these; it must never find the operator's own.
        isolated = {
            "HOME": home,
            "XDG_CACHE_HOME": f"{home}/cache",
            "XDG_CONFIG_HOME": f"{home}/config",
            "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token",
        }
        with mock.patch.dict(os.environ, isolated):
            corpus = _corpus(home)
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
