#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for: only an admin of the server runs programs on it.

``host_types`` are the types whose sessions reach the server's own machine; to
no other type does this rule apply. Of each of the ``kinds`` the server has a
session of its own configuration, ``their-<kind>``, public, of alice of acme,
none of them running. Whatever starts or restarts a session does nothing here.

``people`` are who asks, by the claims of the token that they signed in with;
``link`` says that they hold the control link of the session besides, and
``claims`` null that this is all they have. ``admin_session_scope`` limits an
admin to that one session, here to the one that is asked for.

``doors`` are all requests by which somebody says what a session runs
(``says_what_runs``), and some of the others on such a session. ``{kind}`` stands
for the type. For each kind, a person has a server of their own and makes them
in this order. ``answers`` holds, by kind and person, the ``status`` and, for a
refusal, its ``detail``. The first answers are
of a server with the local rules; those of ``engine_says_yes`` are of one with a
policy engine that allows everybody everything and takes everybody for an admin.

A body with ``"connector_config": "no config"`` cannot be used: whoever is
refused is refused before that is seen. No profile can be of a host type, so an
admin of the server gets a 422 for one. Who may not make or change any session
is told that, as for every other type.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_hostprograms_golden.py
"""

from __future__ import annotations

import json
import logging
import os
import tempfile
import time
from pathlib import Path
from typing import Any
from unittest import mock

OUT = Path(__file__).with_name("hostprograms_golden.json")
SIGNED_WITH = "not-a-secret-of-anybody-just-32-bytes"
LINK = "the-control-link"
KINDS = ["pty", "pty_capture", "shell"]
CONFIGS: dict[str, dict[str, Any]] = {
    "pty": {"command": "/bin/sh"},
    "pty_capture": {"socket_path": "/nowhere/uterm-cap-1.sock"},
    "shell": {},
}
SCOPED = "{the session}"

_OWNER = {"sub": "alice", "roles": ["operator"], "tenant_id": "acme"}
_BOSS = {"sub": "boss", "roles": ["admin"], "tenant_id": "acme"}
_ROOT = {"sub": "root", "roles": ["admin"]}
PEOPLE: dict[str, dict[str, Any]] = {
    "viewer": {"claims": {"sub": "vic", "roles": ["viewer"], "tenant_id": "acme"}, "link": False},
    "operator": {"claims": {"sub": "bob", "roles": ["operator"], "tenant_id": "acme"}, "link": False},
    "operator of no tenant": {"claims": {"sub": "olga", "roles": ["operator"]}, "link": False},
    "owner": {"claims": _OWNER, "link": False},
    "owner with the control link": {"claims": _OWNER, "link": True},
    "tenant's admin": {"claims": _BOSS, "link": False},
    "admin of the session": {
        "claims": {"sub": "sam", "roles": ["admin"], "admin_session_scope": SCOPED},
        "link": False,
    },
    "control link": {"claims": None, "link": True},
    "server's admin": {"claims": _ROOT, "link": False},
    "server's admin with the control link": {"claims": _ROOT, "link": True},
}

_THEIRS = "/api/sessions/their-{kind}"
#: (method, path, body, whether it says what runs). ``CONFIG`` is the one of the kind.
CONFIG = "{config}"
Door = tuple[str, str, dict[str, Any] | None, bool]
DOORS: list[Door] = [
    ("POST", "/api/sessions", {"session_id": "mine", "connector_type": "{kind}", "connector_config": CONFIG}, True),
    ("POST", "/api/sessions", {"session_id": "mine", "connector_type": " {kind} ", "connector_config": CONFIG}, True),
    ("POST", "/api/connect", {"connector_type": "{kind}"}, True),
    ("POST", "/api/connect", {"connector_type": " {kind} "}, True),
    ("POST", "/api/profiles", {"name": "mine", "connector_type": "{kind}"}, True),
    ("PATCH", _THEIRS, {"connector_config": CONFIG}, True),
    ("PATCH", _THEIRS, {"connector_config": "no config"}, True),
    ("PATCH", _THEIRS, {"connector_config": None}, True),
    ("PATCH", _THEIRS, {"connector_config": {}}, True),
    ("PATCH", _THEIRS, {"connector_config": CONFIG, "display_name": "renamed"}, True),
    ("PATCH", _THEIRS, {"display_name": "renamed"}, False),
    ("GET", _THEIRS, None, False),
    ("GET", f"{_THEIRS}/events", None, False),
    ("POST", f"{_THEIRS}/connect", None, False),
    ("POST", f"{_THEIRS}/restart", None, False),
    ("POST", f"{_THEIRS}/mode", {"input_mode": "open"}, False),
    ("POST", "/api/tunnels/their-{kind}/tokens/rotate", None, False),
    ("DELETE", _THEIRS, None, False),
]


class _Yes:
    """A policy engine to which everybody may do everything."""

    def __getattr__(self, name: str) -> Any:
        return mock.AsyncMock(return_value="admin" if name == "resolve_browser_role" else True)


def _filled(value: Any, kind: str) -> Any:
    if value == CONFIG:
        return CONFIGS[kind]
    if isinstance(value, dict):
        return {key: _filled(one, kind) for key, one in value.items()}
    return value.replace("{kind}", kind) if isinstance(value, str) else value


def _headers(person: dict[str, Any], session_id: str) -> dict[str, str]:
    import jwt

    headers = {"cookie": f"uterm_tunnel_{session_id}={LINK}"} if person["link"] else {}
    if person["claims"] is None:
        return headers
    who = {key: session_id if value == SCOPED else value for key, value in person["claims"].items()}
    now = int(time.time())
    claims = {"iss": "test", "aud": "uterm", "iat": now, "nbf": now, "exp": now + 600, **who}
    return headers | {"authorization": f"Bearer {jwt.encode(claims, SIGNED_WITH, algorithm='HS256')}"}


def _app() -> Any:
    from provide.uterm.server.app import create_server_app
    from provide.uterm.server.config import config_from_mapping

    home = Path(os.environ["HOME"])
    theirs = {"auto_start": False, "owner": "alice", "tenant_id": "acme", "visibility": "public"}
    settings = {
        "auth": {
            "mode": "jwt",
            "jwt_public_key_pem": SIGNED_WITH,
            "jwt_algorithms": ["HS256"],
            "jwt_issuer": "test",
            "jwt_audience": "uterm",
            "worker_bearer_token": "w" * 40,
        },
        "sessions": [
            {"session_id": f"their-{kind}", "connector_type": kind, "connector_config": CONFIGS[kind], **theirs}
            for kind in KINDS
        ],
        "profiles": {"directory": str(home / "profiles")},
        "recording": {"directory": str(home / "recordings")},
        "session_persistence": {"state_dir": str(home / "capture")},
    }
    return create_server_app(config_from_mapping(settings), api_only=True)


def _said(client: Any, door: Door, kind: str, headers: dict[str, str]) -> dict[str, Any]:
    method, path, body, _ = door
    said = client.request(method, _filled(path, kind), json=_filled(body, kind), headers=headers)
    refused = {"detail": said.json()["detail"]} if said.status_code in {401, 403} else {}
    return {"status": said.status_code} | refused


def _asked(kind: str, person: dict[str, Any], engine: bool) -> list[dict[str, Any]]:
    """What *person* is answered at each of the doors."""
    from starlette.testclient import TestClient

    from provide.uterm.tunnel.token_hash import hash_token

    app = _app()
    session_id = f"their-{kind}"
    app.state.uterm_tunnel_tokens[session_id] = {"control_token_hash": hash_token(LINK), "tunnel_type": "terminal"}
    if engine:
        app.state.uterm_authz._provider = _Yes()
    with TestClient(app, raise_server_exceptions=False) as client:
        client.headers.clear()
        headers = _headers(person, session_id)
        return [_said(client, door, kind, headers) for door in DOORS]


def _answers(engine: bool) -> list[dict[str, dict[str, Any]]]:
    """For each door, by kind and person."""
    rows: list[dict[str, dict[str, Any]]] = [{kind: {} for kind in KINDS} for _ in DOORS]
    for kind in KINDS:
        for name, person in PEOPLE.items():
            for row, answer in zip(rows, _asked(kind, person, engine), strict=True):
                row[kind][name] = answer
    return rows


def corpus() -> dict[str, Any]:
    from provide.uterm.server.config_schema_base import HOST_CONNECTOR_TYPES

    assert set(KINDS) > HOST_CONNECTOR_TYPES
    doors = [
        {
            "method": door[0],
            "path": door[1],
            "body": door[2],
            "says_what_runs": door[3],
            "answers": local,
            "engine_says_yes": engine,
        }
        for door, local, engine in zip(DOORS, _answers(False), _answers(True), strict=True)
    ]
    return {
        "host_types": sorted(HOST_CONNECTOR_TYPES),
        "kinds": KINDS,
        "configs": CONFIGS,
        "people": PEOPLE,
        "doors": doors,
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
