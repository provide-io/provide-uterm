#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a caller without credentials gets.

Every server HTTP route is called from loopback without credentials, as in
the native consumer tests. The Python suite separately checks non-local
requests. Manager routes and sockets are also called without credentials.
For HTTP, ``status`` is the response status. For WebSockets, it records the
refused handshake status or the close code after a successful handshake.

A port walks its own routes against this. One that is here answers as it says
here, and a public one is a row with any other status than 401 (4403 for the
manager's sockets). One that is not here has to answer 401.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_routeaccess_golden.py
"""

from __future__ import annotations

import asyncio
import json
import logging
import os
import re
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest import mock

from starlette.routing import Mount
from starlette.testclient import TestClient

if TYPE_CHECKING:
    from collections.abc import Iterator

OUT = Path(__file__).with_name("routeaccess_golden.json")


def _routes(app: Any) -> Iterator[tuple[str, str]]:
    for route in app.routes:
        contexts = getattr(route, "effective_route_contexts", None)
        for one in contexts() if contexts else [route]:
            one = one if getattr(one, "path", "") else one.starlette_route
            if isinstance(one, Mount):
                yield "GET", f"{one.path}/{{path}}"
            else:
                yield from ((method, one.path) for method in sorted(getattr(one, "methods", None) or ["WS"]))


def _socket(app: Any, path: str) -> int:
    """How *app* refuses a socket. One that it leaves open is an error here."""
    told: list[dict[str, Any]] = [{"type": "websocket.connect"}, {"type": "websocket.disconnect", "code": 1000}]
    said: list[Any] = []

    async def receive() -> Any:
        return told.pop(0)

    async def send(message: Any) -> None:
        said.append(message)

    extensions: dict[str, Any] = {"websocket.http.response": {}}
    scope = {"type": "websocket", "path": path, "query_string": b"", "headers": [], "extensions": extensions}
    asyncio.run(app(scope, receive, send))
    kinds = {"websocket.close": "code", "websocket.http.response.start": "status"}
    return int(next(message[kinds[message["type"]]] for message in said if message["type"] in kinds))


def _status(app: Any, client: TestClient, method: str, template: str) -> int:
    path = re.sub(r"\{[^}]*\}", "s1", template)
    return _socket(app, path) if method == "WS" else int(client.request(method, path, json={}).status_code)


def _rows(app: Any, client: TestClient) -> list[dict[str, Any]]:
    return [
        {"method": method, "path": path, "status": _status(app, client, method, path)}
        for method, path in sorted(set(_routes(app)), key=lambda route: (route[1], route[0]))
    ]


def _server_rows(at: Path) -> list[dict[str, Any]]:
    from provide.uterm.server import app as server_app
    from provide.uterm.server.config import config_from_mapping

    auth = {"mode": "jwt", "jwt_public_key_pem": "k" * 40, "worker_bearer_token": "w" * 40}
    session = {"session_id": "s1", "connector_type": "shell", "auto_start": False, "visibility": "public"}
    config = {"auth": auth, "sessions": [session], "recording": {"directory": str(at)}}
    with mock.patch.object(server_app, "_validate_frontend_assets"):
        app = server_app.create_server_app(config_from_mapping(config))
    with TestClient(app, follow_redirects=False, client=("127.0.0.1", 0)) as client:
        return _rows(app, client)


def _manager_rows(at: Path) -> list[dict[str, Any]]:
    from provide.uterm.manager.app import create_manager_app
    from provide.uterm.manager.config import ManagerConfig

    with mock.patch.dict(os.environ, {"UTERM_MANAGER_API_TOKEN": "operator-token"}):
        app, _manager = create_manager_app(ManagerConfig(state_file=str(at / "state.json"), log_dir=str(at)))
    return _rows(app, TestClient(app, follow_redirects=False))


def main() -> None:
    logging.disable(logging.CRITICAL)
    with tempfile.TemporaryDirectory() as directory:
        at = Path(directory)
        isolated = {"HOME": directory, "XDG_CACHE_HOME": directory, "UTERM_DEV_TOKEN_PATH": str(at / "dev_token")}
        with mock.patch.dict(os.environ, isolated):
            corpus = {"server": _server_rows(at), "manager": _manager_rows(at)}
    OUT.write_text(json.dumps(corpus, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {sum(map(len, corpus.values()))} rows to {OUT.name}")


if __name__ == "__main__":
    main()
