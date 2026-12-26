#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A tunnel is asked of the server that was named, and of no other."""

from __future__ import annotations

import threading
from collections.abc import Callable, Iterator
from http.server import BaseHTTPRequestHandler, HTTPServer
from typing import Any

import pytest

from provide.uterm.cli import inspect, share, tunnel

CREATE: dict[str, Callable[[str], Any]] = {
    "share": lambda server: share._create_tunnel(server, "name", "token"),
    "tunnel": lambda server: tunnel._create_tunnel(server, "name", "token", 1),
    "inspect": lambda server: inspect._create_tunnel(server, "name", "token", 1),
}


@pytest.fixture
def servers() -> Iterator[Callable[[int, str], tuple[str, list[str]]]]:
    """Make a server that answers every request with a status and a location, and notes who asked."""
    started: list[HTTPServer] = []

    def start(status: int, location: str) -> tuple[str, list[str]]:
        asked: list[str] = []

        class Handler(BaseHTTPRequestHandler):
            def _answer(self) -> None:
                self.rfile.read(int(self.headers.get("Content-Length", 0)))
                asked.append(f"{self.command} {self.path} {self.headers.get('Authorization')}")
                self.send_response(status)
                self.send_header("Location", location)
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"{}")

            do_GET = do_POST = _answer  # noqa: N815

            def log_message(self, *_args: object) -> None: ...

        server = HTTPServer(("127.0.0.1", 0), Handler)
        started.append(server)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return f"http://127.0.0.1:{server.server_port}", asked

    yield start
    for server in started:
        server.shutdown()
        server.server_close()


@pytest.mark.parametrize("command", CREATE)
@pytest.mark.parametrize("status", [301, 302, 303, 307, 308])
def test_a_redirect_is_an_answer(
    command: str,
    status: int,
    servers: Callable[[int, str], tuple[str, list[str]]],
    capsys: pytest.CaptureFixture[str],
) -> None:
    other, asked_other = servers(200, "/")
    named, asked_named = servers(status, f"{other}/elsewhere")
    with pytest.raises(SystemExit):
        CREATE[command](named)
    assert asked_named == ["POST /api/tunnels Bearer token"]
    assert asked_other == []
    assert f"tunnel creation failed (HTTP {status})" in capsys.readouterr().err


@pytest.mark.parametrize("command", CREATE)
def test_the_answer_of_the_server_that_was_named_is_taken(
    command: str, servers: Callable[[int, str], tuple[str, list[str]]]
) -> None:
    named, asked = servers(200, "/")
    assert CREATE[command](named) == {}
    assert asked == ["POST /api/tunnels Bearer token"]
