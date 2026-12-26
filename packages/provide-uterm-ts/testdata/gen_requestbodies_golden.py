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
* ``routes``: every route that takes a body, except the ones for the picture of a
  graphical session (corpus ``guiroutes``) and for PAM (``jsonnesting``). An admin of a tenant
  sends each of ``bodies`` to a server of its own, which holds the stopped session
  ``s1`` with a worker, a profile, a fan-out group and a graphical target. ``good``
  is the body that stands for ``@good``. ``statuses`` has the answers in the order
  of ``bodies``; ``details`` what each of them says, null when it is a list of the
  framework's, which has its own words in every language.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_requestbodies_golden.py
"""

from __future__ import annotations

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
]


def _answer(method: str, path: str, good: dict[str, Any], body: str | None, kind: str | None) -> tuple[int, Any]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app, default_server_config
    from provide.uterm.server.models import SessionDefinition

    with tempfile.TemporaryDirectory() as folder:
        config = default_server_config()
        config.auth.mode = "header"
        config.auth.header_mode_acknowledged = True
        config.auth.worker_bearer_token = "w" * 40
        config.auth.api_keys_enabled = True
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

            def made(at: str, of: dict[str, Any], key: str) -> str:
                answer = client.post(at, json=of, headers=ADMIN)
                assert answer.is_success, answer.text
                return str(answer.json()[key])

            if "{profile}" in path:
                path = path.format(profile=made("/api/profiles", ROUTES[9][2], "profile_id"))
            elif "{group}" in path:
                path = path.format(group=made("/api/fanout/groups", ROUTES[12][2], "group_id"))
            elif "{target}" in path:
                path = path.format(target=made("/api/graphical-targets", ROUTES[15][2], "target_id"))
            elif "{lease}" in path:
                path = path.format(lease=made("/worker/s1/hijack/acquire", {}, "hijack_id"))
            content = json.dumps(good).encode() if body == GOOD else None if body is None else bytes.fromhex(body)
            headers = ADMIN if kind is None else {**ADMIN, "content-type": kind}
            answer = client.request(method, path, content=content, headers=headers)
    said = answer.json() or {}
    detail = said.get("detail", said.get("error"))
    return answer.status_code, detail if isinstance(detail, str) else None


def _route(method: str, path: str, good: dict[str, Any]) -> dict[str, Any]:
    answers = [_answer(method, path, good, body, kind) for _, body, kind in BODIES]
    return {
        "method": method,
        "path": path,
        "good": good,
        "statuses": [status for status, _ in answers],
        "details": [detail for _, detail in answers],
    }


def main() -> None:
    corpus = {
        "bodies": [{"name": name, "body": body, "type": kind} for name, body, kind in BODIES],
        "routes": [_route(*route) for route in ROUTES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home:
        os.environ.update(HOME=home, XDG_CACHE_HOME=home, XDG_CONFIG_HOME=home, UTERM_DEV_TOKEN_PATH=f"{home}/token")
        main()
