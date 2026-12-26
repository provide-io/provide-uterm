#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what `DELETE /api/sessions` deletes.

Before every row the server has the ``sessions``, each with its ``state`` and
how many seconds ago it stopped (null for one that did not). An admin sends
``body``; ``left`` are the sessions that are there afterwards. ``detail`` is
the refusal, null where the words are those of the JSON parser.

**Only an explicit ``{"filter": {}}`` means all of them.** A field that is not
known, in the body or in the filter, and a state that no session can be in are
refused and delete nothing: passing over what was to narrow the choice would
delete more than was asked for.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_bulkdelete_golden.py
"""

from __future__ import annotations

import json
import os
import tempfile
import time
from pathlib import Path
from typing import Any
from unittest import mock

OUT = Path(__file__).with_name("bulkdelete_golden.json")
ADMIN = {"x-uterm-principal": "alice", "x-uterm-role": "admin", "content-type": "application/json"}

SESSIONS: list[dict[str, Any]] = [
    {"session_id": "running", "state": "running", "stopped_ago_s": None},
    {"session_id": "starting", "state": "starting", "stopped_ago_s": None},
    {"session_id": "failed", "state": "error", "stopped_ago_s": None},
    {"session_id": "stopped-now", "state": "stopped", "stopped_ago_s": 10},
    {"session_id": "stopped-long-ago", "state": "stopped", "stopped_ago_s": 7200},
]

# (name, body).
CASES: list[tuple[str, str]] = [
    ("everything", '{"filter": {}}'),
    ("the stopped ones", '{"filter": {"state": "stopped"}}'),
    ("the running ones", '{"filter": {"state": "running"}}'),
    ("the starting ones", '{"filter": {"state": "starting"}}'),
    ("the failed ones", '{"filter": {"state": "error"}}'),
    ("by age", '{"filter": {"older_than_s": 3600}}'),
    ("by age, a fraction", '{"filter": {"older_than_s": 0.5}}'),
    ("by age, as text", '{"filter": {"older_than_s": "3600"}}'),
    ("by age, all that stopped", '{"filter": {"older_than_s": 0}}'),
    ("by both", '{"filter": {"state": "stopped", "older_than_s": 3600}}'),
    ("by both, which none is", '{"filter": {"state": "running", "older_than_s": 1}}'),
    ("no body", ""),
    ("a body that is no JSON", "{"),
    ("a null body", "null"),
    ("a list for a body", "[]"),
    ("an empty body object", "{}"),
    ("a filter with a typo", '{"filters": {"state": "stopped"}}'),
    ("a filter in capitals", '{"Filter": {"state": "stopped"}}'),
    ("the state without a filter", '{"state": "stopped"}'),
    ("the state beside an empty filter", '{"filter": {}, "state": "stopped"}'),
    ("another field beside a filter", '{"filter": {"state": "stopped"}, "dry_run": true}'),
    ("a null filter", '{"filter": null}'),
    ("a list for a filter", '{"filter": []}'),
    ("text for a filter", '{"filter": "stopped"}'),
    ("a state with a typo", '{"filter": {"sate": "stopped"}}'),
    ("a state in capitals", '{"filter": {"State": "stopped"}}'),
    ("an age with a typo", '{"filter": {"older_than": 3600}}'),
    ("a state, and an age with a typo", '{"filter": {"state": "stopped", "older_than": 3600}}'),
    ("a session id", '{"filter": {"session_id": "running"}}'),
    ("a state that there is not", '{"filter": {"state": "stoped"}}'),
    ("a state of a session that is gone", '{"filter": {"state": "deleted"}}'),
    ("a state written in capitals", '{"filter": {"state": "Stopped"}}'),
    ("a state with a blank", '{"filter": {"state": "stopped "}}'),
    ("an empty state", '{"filter": {"state": ""}}'),
    ("a blank state", '{"filter": {"state": " "}}'),
    ("a null state", '{"filter": {"state": null}}'),
    ("a list of states", '{"filter": {"state": ["stopped", "error"]}}'),
    ("a number for a state", '{"filter": {"state": 0}}'),
    ("a boolean for a state", '{"filter": {"state": false}}'),
    ("a null age", '{"filter": {"older_than_s": null}}'),
    ("an empty age", '{"filter": {"older_than_s": ""}}'),
    ("an age in words", '{"filter": {"older_than_s": "1h"}}'),
    ("a boolean for an age", '{"filter": {"older_than_s": false}}'),
    ("an age that is no finite number", '{"filter": {"older_than_s": 1e999}}'),
]


def _case(client: Any, name: str, body: str) -> dict[str, Any]:
    registry = client.app.state.uterm_registry
    now = time.time()
    with mock.patch("provide.uterm.server.runtime.HostedSessionRuntime.start", mock.AsyncMock()):
        for session in SESSIONS:
            session_id = session["session_id"]
            if session_id not in registry._runtimes:
                created = client.post("/api/sessions", json={"session_id": session_id}, headers=ADMIN)
                assert created.status_code == 200
            runtime = registry._runtimes[session_id]
            runtime._state = session["state"]
            runtime._stopped_at = None if session["stopped_ago_s"] is None else now - session["stopped_ago_s"]
        answer = client.request("DELETE", "/api/sessions", content=body, headers=ADMIN)
    assert answer.status_code < 500, (name, answer.text)
    said = answer.json()
    detail = said.get("detail")
    return {
        "name": name,
        "body": body,
        "status": answer.status_code,
        "deleted": said.get("deleted"),
        "detail": detail if isinstance(detail, str) else None,
        "left": [s["session_id"] for s in SESSIONS if s["session_id"] in registry._runtimes],
    }


def corpus() -> dict[str, Any]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app, default_server_config

    home = Path(os.environ["HOME"])
    config = default_server_config()
    config.sessions = []
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.profiles.directory = home / "profiles"
    config.recording.directory = home / "recordings"
    client = TestClient(create_server_app(config, api_only=True), raise_server_exceptions=False)
    client.headers.clear()
    return {"sessions": SESSIONS, "cases": [_case(client, *case) for case in CASES]}


def main() -> None:
    OUT.write_text(json.dumps(corpus(), indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as home:
        os.environ.update(HOME=home, XDG_CACHE_HOME=home, XDG_CONFIG_HOME=home, UTERM_DEV_TOKEN_PATH=f"{home}/token")
        main()
