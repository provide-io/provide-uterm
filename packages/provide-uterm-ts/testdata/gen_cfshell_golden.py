#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for who may use the shell of the edge.

A session whose id begins with ``ushell-`` runs commands in its Durable Object.
They reach every session and the registry and ask nobody. So everything of such
a session takes the admin role by the caller's own sign-in, and the whole of it,
not one confined to a session by the claim ``admin_session_scope``, whoever owns it,
whatever its visibility, and whether or not the registry knows it.

* ``object`` is what the session's object answers, each row in a new one.
  ``visibility`` is that of its entry in the registry, which belongs to alice
  and has digests of the tokens ``share``, ``control`` and ``agent``; ``null``
  is a session without an entry. ``link`` is the token in the cookie
  ``uterm_tunnel_{id}``. ``bearer`` is a worker's token in place of a sign-in:
  ``deployment`` that of all workers, any other as it stands. ``status`` is 101
  where a WebSocket is opened, and ``error`` is there with a refusal.
* ``worker`` is what the Worker answers before any object is asked. ``body`` is
  sent as JSON. The registry has the shell, one ordinary public session, and
  the profile ``profile-1`` of a shell, which alice shares.
* ``listed`` is which of the two sessions each of them finds in the listing.

``people`` are the ones who ask; ``who`` is ``null`` for somebody without a
sign-in.

# uv-package: provide-uterm-cloudflare

Usage (from the repository root)::

    uv run --package provide-uterm-cloudflare python \\
        packages/provide-uterm-ts/testdata/gen_cfshell_golden.py
"""

from __future__ import annotations

import asyncio
import json
import logging
import sys
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "provide-uterm-cloudflare/tests"))

from cf_session_doubles import WORKER_BEARER, Edge, Fleet, Registry, bearer  # noqa: E402
from cf_tokens import JWKS, JWKS_URL, signed  # noqa: E402
from provide.uterm.api_routes import API_ROUTES, RouteScope  # noqa: E402
from provide.uterm.cloudflare.auth import jwt as worker_jwt  # noqa: E402

from provide.uterm.tunnel.token_hash import hash_token  # noqa: E402

OUT = HERE / "cfshell_golden.json"

SHELL = "ushell-1"
PEOPLE = {
    "the owner": {"subject": "alice", "role": "operator"},
    "an operator": {"subject": "bob", "role": "operator"},
    "a viewer": {"subject": "dave", "role": "viewer"},
    "an admin of this session only": {"subject": "eve", "role": "admin", "admin_session_scope": SHELL},
    "an admin": {"subject": "carol", "role": "admin"},
}
ROUTES = [
    *((route.method.value, route.template) for route in API_ROUTES if route.scope is RouteScope.SESSION),
    ("POST", "/worker/{session_id}/input_mode"),
    ("POST", "/worker/{session_id}/disconnect_worker"),
    ("POST", "/worker/{session_id}/hijack/acquire"),
    *(("POST", f"/worker/{{session_id}}/hijack/h1/{what}") for what in ("heartbeat", "send", "step", "release")),
    *(("GET", f"/worker/{{session_id}}/hijack/h1/{what}") for what in ("snapshot", "events")),
]
TERMINAL = f"/ws/browser/{SHELL}/term"
AGENTS = (f"/ws/worker/{SHELL}/term", f"/ws/raw/{SHELL}/term", f"/tunnel/{SHELL}")

Row = dict[str, Any]


def _entry(visibility: str) -> Row:
    return {
        "session_id": SHELL,
        "owner": "alice",
        "connector_type": "ushell",
        "visibility": visibility,
        "share_invite_hash": hash_token("invite"),
        "share_invite_token": "share",
        **{f"{name}_token_hash": hash_token(name) for name in ("share", "control")},
        "worker_token_hash": hash_token("agent"),
    }


def _headers(row: Row) -> dict[str, str]:
    headers = {}
    if row.get("who") is not None:
        person = PEOPLE[row["who"]]
        claims = {"sub": person["subject"], "roles": [person["role"]], "exp": 4_102_444_800}
        scope = person.get("admin_session_scope")
        headers |= bearer(signed({**claims, "admin_session_scope": scope} if scope else claims))
    if row.get("bearer") is not None:
        headers |= bearer(WORKER_BEARER if row["bearer"] == "deployment" else row["bearer"])
    if row.get("link") is not None:
        headers["cookie"] = f"uterm_tunnel_{SHELL}={row['link']}"
    return headers


def _answered(row: Row, status: int, body: Any) -> Row:
    refused = {} if status < 400 else {name: body[name] for name in ("error", "detail") if name in body}
    return {**row, "status": status, **refused}


async def _ask_object(row: Row) -> Row:
    visibility = row["visibility"]
    edge = Edge(SHELL, Registry({SHELL: _entry(visibility)} if visibility else {}))
    if row["method"] == "WS":
        status, _ = await edge.knock(row["path"], _headers(row))
        # A refused upgrade is answered like any other request; see the rows of GET.
        return {**row, "status": status}
    status, body = await edge.ask(row["path"], method=row["method"], body={}, headers=_headers(row))
    return _answered(row, status, body)


def _object_rows() -> list[Row]:
    rows: list[Row] = []
    for who, visibility in (("the owner", "private"), ("an operator", "operator"), ("a viewer", "public")):
        for method, template in ROUTES:
            path = template.format(session_id=SHELL, webhook_id="w1")
            rows.append({"who": who, "visibility": visibility, "method": method, "path": path})
    status = f"/api/sessions/{SHELL}"
    for who in PEOPLE:
        for visibility in ("private", "operator", "public", None):
            for method, path in (("GET", status), ("WS", TERMINAL)):
                rows.append({"who": who, "visibility": visibility, "method": method, "path": path})
    for who in (None, *PEOPLE):
        for link in ("share", "control"):
            for method, path in (("GET", status), ("WS", TERMINAL)):
                rows.append({"who": who, "link": link, "visibility": "public", "method": method, "path": path})
    for path in AGENTS:
        for token in ("deployment", "agent", "made-up"):
            rows.append({"who": None, "bearer": token, "visibility": "private", "method": "WS", "path": path})
    return rows


def _fleet() -> Fleet:
    fleet = Fleet()
    fleet.registry.say(SHELL, **_entry("public"))
    fleet.registry.say("s1", session_id="s1", visibility="public")
    profile = {"profile_id": "profile-1", "owner": "alice", "visibility": "shared", "connector_type": "ushell"}
    fleet.registry.data["profile:profile-1"] = json.dumps(profile)
    return fleet


async def _ask_worker(row: Row) -> Row:
    answer = await _fleet().ask(row["path"], _headers(row), row["method"], row.get("body"))
    return _answered(row, answer.status, json.loads(answer.body) if answer.status >= 400 else None)


def _worker_rows() -> list[Row]:
    rows: list[Row] = []
    shell = {"connector_type": "ushell"}
    for who in PEOPLE:
        rows += [
            {"who": who, "method": "POST", "path": "/api/connect", "body": shell},
            {"who": who, "method": "POST", "path": "/api/connect", "body": {"connector_type": "shell"}},
            {"who": who, "method": "POST", "path": "/api/profiles", "body": shell},
            {"who": who, "method": "GET", "path": "/api/profiles/profile-1"},
            {"who": who, "method": "PUT", "path": "/api/profiles/profile-1", "body": {}},
            {"who": who, "method": "DELETE", "path": "/api/profiles/profile-1"},
            {"who": who, "method": "POST", "path": "/api/profiles/profile-1/connect"},
            {"who": who, "method": "POST", "path": f"/api/tunnels/{SHELL}/tokens/rotate"},
            {"who": who, "method": "DELETE", "path": f"/api/tunnels/{SHELL}/tokens"},
        ]
    for link in (None, "share", "control"):
        rows += [
            {"who": None, "link": link, "method": "GET", "path": path}
            for path in (f"/s/{SHELL}?invite=invite", f"/app/session/{SHELL}", f"/api/sessions/{SHELL}")
        ]
    return rows


async def _listed(who: str) -> list[str]:
    answer = await _fleet().ask("/api/sessions", _headers({"who": who}))
    return [str(session["session_id"]) for session in json.loads(answer.body)]


async def _corpus() -> Row:
    return {
        "session_id": SHELL,
        "people": PEOPLE,
        "object": [await _ask_object(row) for row in _object_rows()],
        "worker": [await _ask_worker(row) for row in _worker_rows()],
        "listed": {who: await _listed(who) for who in PEOPLE},
    }


def main() -> None:
    logging.disable(logging.WARNING)
    # As if the keys had been fetched already.
    worker_jwt._JWKS_CACHE[JWKS_URL] = (float("inf"), JWKS)
    corpus = asyncio.run(_corpus())
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['object'])} + {len(corpus['worker'])} rows)")


if __name__ == "__main__":
    main()
