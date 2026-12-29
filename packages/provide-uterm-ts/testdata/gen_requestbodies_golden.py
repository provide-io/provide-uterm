#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for request bodies that are no JSON object.

A body that cannot be read is not the same as an empty one: a route that takes
the one for the other changes something that nobody asked for.

* ``bodies``: each body sent, in hexadecimal, null for a request without one,
  and the ``type`` it is sent as, null where the request names none.
* ``routes``: every route that takes a body. An admin of a tenant sends each of
  ``bodies`` to a server of its own, which holds the stopped session ``s1`` with a
  worker and a console kept in memory, the session ``pam-bob-capture-4-10`` that has
  ended, a profile, a fan-out group and a graphical target. ``good`` is the body that
  stands for ``@good``. ``statuses`` has the answers in the order of ``bodies``;
  ``details`` what each of them says, null when it is a list of the framework's, which
  has its own words in every language, or no text (corpus ``graphicaltargets``).
* ``needed``: objects that leave out what the route cannot do without, or say it with
  nothing, sent to a server as above. What is refused changes nothing.
* ``limits``: the least and the most a field may be, and what is just past them, sent
  as ``field`` along with ``others``. A field has either ``value``, or ``count`` times
  the character ``of``: a length is one of characters, not of bytes. A value out of
  range is refused and never brought into it. The rows of ``input_mode`` have what is
  one of its two words and what only looks like it.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_requestbodies_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

OUT = Path(__file__).with_name("requestbodies_golden.json")
ADMIN = {"x-uterm-principal": "alice", "x-uterm-role": "admin", "x-uterm-tenant": "acme"}
JSON = "application/json"
GOOD = "@good"

# (name, body, content type).
BODIES: list[tuple[str, str | None, str | None]] = [
    ("the good one", GOOD, JSON),
    ("the good one with a charset", GOOD, f"{JSON}; charset=utf-8"),
    ("the good one as another JSON type", GOOD, "application/problem+json"),
    ("the good one as plain text", GOOD, "text/plain"),
    ("the good one as a form", GOOD, "application/x-www-form-urlencoded"),
    ("the good one of no type", GOOD, None),
    ("none", None, None),
    ("none as JSON", None, JSON),
    ("an empty object", b"{}".hex(), JSON),
    ("white space", b" \n".hex(), JSON),
    ("null", b"null".hex(), JSON),
    ("a list", b"[]".hex(), JSON),
    ("text", b'"x"'.hex(), JSON),
    ("a number", b"0".hex(), JSON),
    ("false", b"false".hex(), JSON),
    ("an object that does not end", b"{".hex(), JSON),
    ("an object and more", b"{} x".hex(), JSON),
    ("no JSON", b"input_mode=open".hex(), JSON),
    ("no UTF-8", b'{"a":"\xff"}'.hex(), JSON),
]

# (method, path, good body).
ROUTES: list[tuple[str, str, dict[str, Any]]] = [
    ("POST", "/api/sessions", {"session_id": "s2", "connector_type": "shell", "auto_start": False}),
    ("PATCH", "/api/sessions/s1", {"display_name": "d"}),
    ("DELETE", "/api/sessions", {"filter": {"state": "error"}}),
    ("POST", "/api/sessions/s1/mode", {"input_mode": "hijack"}),
    ("POST", "/api/sessions/s1/annotate", {"label": "x"}),
    ("POST", "/api/sessions/s1/viewers/revoke", {"subject": "share:s1:a"}),
    ("PATCH", "/api/previous-sessions/pam-bob-capture-4-10", {"owner": "carol"}),
    ("POST", "/api/pam-events", {"event": "open", "username": "bob", "tty": "/dev/pts/3"}),
    ("POST", "/api/sessions/s1/webhooks", {"url": "https://8.8.8.8/hook"}),
    ("POST", "/api/connect", {"connector_type": "shell"}),
    ("POST", "/api/tunnels", {"display_name": "t"}),
    ("POST", "/api/keys", {"name": "k", "scopes": ["viewer"]}),
    ("POST", "/api/profiles", {"name": "p", "connector_type": "shell"}),
    ("PUT", "/api/profiles/{profile}", {"name": "q"}),
    ("POST", "/api/profiles/{profile}/connect", {"password": "pw"}),
    ("POST", "/api/fanout/groups", {"name": "g", "worker_ids": ["s1"]}),
    ("POST", "/api/fanout/groups/{group}/send", {"data": "x"}),
    ("POST", "/api/fanout/groups/{group}/grants", {"grantee": "bob"}),
    ("POST", "/api/graphical-targets", {"display_name": "t", "endpoint": "192.0.2.1:5900"}),
    ("PUT", "/api/graphical-targets/{target}", {"display_name": "u", "endpoint": "192.0.2.1:5900"}),
    ("POST", "/worker/s1/input_mode", {"input_mode": "hijack"}),
    ("POST", "/worker/s1/hijack/acquire", {"owner": "o", "lease_s": 60}),
    ("POST", "/worker/s1/hijack/{lease}/heartbeat", {"lease_s": 60}),
    ("POST", "/worker/s1/hijack/{lease}/send", {"keys": "x"}),
    ("POST", "/worker/s1/hijack/{lease}/step", {}),
    ("POST", "/worker/s1/hijack/{lease}/release", {}),
    # There is no such target, which is only seen once the body was read.
    ("POST", "/worker/s1/gui/attach", {"target_id": "none"}),
    ("POST", "/worker/s1/hijack/{lease}/gui/click", {"x": 1, "y": 1}),
    ("POST", "/worker/s1/hijack/{lease}/gui/type", {"text": "x"}),
    ("POST", "/worker/s1/hijack/{lease}/gui/key", {"key_name": "Enter"}),
    ("POST", "/worker/s1/hijack/{lease}/gui/drag", {"end_x": 1, "end_y": 1}),
]
GROUPS, SEND, GRANTS = (path for _, path, _ in ROUTES if path.startswith("/api/fanout/"))
ANNOTATE = "/api/sessions/s1/annotate"

# (path, body).
NEEDED: list[tuple[str, dict[str, Any]]] = [
    (GROUPS, {"worker_ids": ["s1"]}),
    (GROUPS, {"name": "", "worker_ids": ["s1"]}),
    (GROUPS, {"name": "g"}),
    (GROUPS, {"name": "g", "worker_ids": []}),
    (SEND, {}),
    (SEND, {"data": ""}),
    (GRANTS, {}),
    (GRANTS, {"grantee": ""}),
    (ANNOTATE, {}),
    (ANNOTATE, {"label": ""}),
    (ANNOTATE, {"label": "  "}),
]

ACQUIRE = "/worker/s1/hijack/acquire"
HEARTBEAT = "/worker/s1/hijack/{lease}/heartbeat"
KEYS = "/worker/s1/hijack/{lease}/send"
KEY: dict[str, Any] = {"keys": "x", "timeout_ms": 100}

# (path, the other fields, field, least, most).
NUMBERS: list[tuple[str, dict[str, Any], str, int, int]] = [
    (ACQUIRE, {}, "lease_s", 1, 14_400),
    (HEARTBEAT, {}, "lease_s", 1, 14_400),
    (KEYS, {"keys": "x"}, "timeout_ms", 100, 30_000),
    (KEYS, KEY, "poll_interval_ms", 50, 5_000),
]
TEXTS: list[tuple[str, dict[str, Any], str, int, int]] = [
    (ACQUIRE, {}, "owner", 1, 200),
    (KEYS, {}, "keys", 1, 10_000),
    (KEYS, KEY, "expect_prompt_id", 0, 200),
    (KEYS, KEY, "expect_regex", 0, 200),
]
MODES = ["hijack", "open", "", "Open", "open\n", " open", "opened"]

CONNECT, KEY_ROUTE, TARGETS = "/api/connect", "/api/keys", "/api/graphical-targets"
TARGET: dict[str, Any] = {"display_name": "t", "endpoint": "192.0.2.1:5900"}


def _near(word: str) -> list[str]:
    """A word, and what is nearly it."""
    return [word, f" {word}", f"{word}\n", word.upper(), ""]


# (path, the other fields, field, values). A field that takes one of a few words takes the word itself.
WORDS: list[tuple[str, dict[str, Any], str, list[Any]]] = [
    ("/api/sessions/s1/mode", {}, "input_mode", MODES),
    ("/worker/s1/input_mode", {}, "input_mode", MODES),
    (CONNECT, {"connector_type": "shell"}, "input_mode", MODES),
    (CONNECT, {}, "connector_type", _near("shell")),
    (KEY_ROUTE, {"name": "k"}, "scopes", [[role] for role in _near("admin")]),
    (TARGETS, TARGET, "protocol", _near("rfb")),
]


def _good(path: str) -> dict[str, Any]:
    return next(good for method, at, good in ROUTES if (method, at) == ("POST", path))


def _answer(method: str, path: str, content: bytes | None, kind: str | None = JSON) -> tuple[int, Any]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app, default_server_config
    from provide.uterm.server.capture_state import CaptureStateStore
    from provide.uterm.server.gui_session import MemoryGraphicalSession
    from provide.uterm.server.models import SessionDefinition

    with tempfile.TemporaryDirectory() as folder:
        config = default_server_config()
        config.auth.mode = "header"
        config.auth.header_mode_acknowledged = True
        config.auth.worker_bearer_token = "w" * 40
        config.auth.api_keys_enabled = True
        config.session_persistence.previous_keep_days = 7
        config.session_persistence.state_dir = Path(folder) / "ended"
        ended = CaptureStateStore(Path(folder) / "ended", persist=False, keep_days=7, scrollback_lines=100)
        login = {"socket_path": "/run/uterm-capture/s.sock"}
        ended.track(
            SessionDefinition(
                session_id="pam-bob-capture-4-10",
                connector_type="pty_capture",
                connector_config=login,
                owner="bob",
                visibility="public",
                tenant_id="acme",
            ),
            "i",
        )
        asyncio.run(ended.save_screen("pam-bob-capture-4-10", {"screen": "x", "cols": 80, "rows": 25}, []))
        asyncio.run(ended.end("pam-bob-capture-4-10"))
        config.profiles.directory = Path(folder) / "profiles"
        config.recording.directory = Path(folder) / "recordings"
        config.sessions = [
            SessionDefinition(session_id="s1", connector_type="shell", auto_start=False, tenant_id="acme")
        ]
        app = create_server_app(config, api_only=True)
        with (
            mock.patch("provide.uterm.server.runtime.HostedSessionRuntime.start", mock.AsyncMock()),
            TestClient(app, raise_server_exceptions=False) as client,
        ):
            assert client.portal is not None
            client.portal.call(app.state.uterm_hub.register_worker, "s1", mock.AsyncMock())
            app.state.uterm_hub.registry.require("s1").graphical_session = MemoryGraphicalSession()

            def made(at: str, of: dict[str, Any], key: str) -> str:
                answer = client.post(at, json=of, headers=ADMIN)
                assert answer.is_success, answer.text
                return str(answer.json()[key])

            if "{profile}" in path:
                path = path.format(profile=made("/api/profiles", _good("/api/profiles"), "profile_id"))
            elif "{group}" in path:
                path = path.format(group=made(GROUPS, _good(GROUPS), "group_id"))
            elif "{target}" in path:
                path = path.format(target=made("/api/graphical-targets", _good("/api/graphical-targets"), "target_id"))
            elif "{lease}" in path:
                path = path.format(lease=made("/worker/s1/hijack/acquire", {}, "hijack_id"))
            headers = ADMIN if kind is None else {**ADMIN, "content-type": kind}
            answer = client.request(method, path, content=content, headers=headers)
    said = answer.json() or {}
    detail = said.get("detail", said.get("error"))
    return answer.status_code, detail if isinstance(detail, str) else None


def _route(method: str, path: str, good: dict[str, Any]) -> dict[str, Any]:
    sent = {GOOD: json.dumps(good).encode(), None: None}
    answers = [
        _answer(method, path, sent[body] if body in sent else bytes.fromhex(body or ""), kind)
        for _, body, kind in BODIES
    ]
    return {
        "method": method,
        "path": path,
        "good": good,
        "statuses": [status for status, _ in answers],
        "details": [detail for _, detail in answers],
    }


def _asked(path: str, body: dict[str, Any]) -> dict[str, Any]:
    status, detail = _answer("POST", path, json.dumps(body).encode())
    return {"method": "POST", "path": path, "status": status, "detail": detail}


def _limits() -> list[dict[str, Any]]:
    rows = []

    def row(path: str, others: dict[str, Any], field: str, value: Any, said: dict[str, Any]) -> None:
        rows.append({**_asked(path, {**others, field: value}), "others": others, "field": field, **said})

    for path, others, field, least, most in NUMBERS:
        for value in (least - 1, least, least + 1, most - 1, most, most + 1):
            row(path, others, field, value, {"value": value})
    for path, others, field, least, most in TEXTS:
        for count in sorted({max(least - 1, 0), least, most - 1, most, most + 1}):
            for of in ("x", "\U0001f511") if count else ("x",):
                row(path, others, field, of * count, {"of": of, "count": count})
    for path, others, field, words in WORDS:
        for word in words:
            row(path, others, field, word, {"value": word})
    return rows


def main() -> None:
    corpus = {
        "bodies": [{"name": name, "body": body, "type": kind} for name, body, kind in BODIES],
        "routes": [_route(*route) for route in ROUTES],
        "needed": [{**_asked(path, body), "body": body} for path, body in NEEDED],
        "limits": _limits(),
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home:
        os.environ.update(HOME=home, XDG_CACHE_HOME=home, XDG_CONFIG_HOME=home, UTERM_DEV_TOKEN_PATH=f"{home}/token")
        main()
