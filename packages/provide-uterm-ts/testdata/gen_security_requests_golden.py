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

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_security_requests_golden.py
"""

from __future__ import annotations

import json
import os
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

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


def _corpus(home: str) -> dict[str, Any]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app, default_server_config

    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "w" * 40
    config.profiles.directory = Path(home) / "profiles"
    config.recording.directory = Path(home) / "recordings"
    client = TestClient(create_server_app(config, api_only=True), raise_server_exceptions=False)
    # No connector is ever built: what is recorded is what one would be given.
    with mock.patch("provide.uterm.server.runtime.HostedSessionRuntime.start", mock.AsyncMock()):
        return {
            "tunnel_ttl": [_tunnel_case(client, *case) for case in TUNNEL_TTLS],
            "quick_connect": [_connect_case(client, *case) for case in QUICK_CONNECTS],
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
