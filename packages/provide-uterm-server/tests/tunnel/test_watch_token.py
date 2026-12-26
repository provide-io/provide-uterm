#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Which server ``uterm watch`` sends which token to."""

from __future__ import annotations

import asyncio
import threading
from pathlib import Path
from urllib.parse import urlsplit

import pytest
from websockets.sync.server import Request, Response, ServerConnection, serve

from provide.uterm.cli import _build_parser
from provide.uterm.cli._watch_app import WatchApp
from provide.uterm.defaults import TerminalDefaults

LINK = "https://warp.example/s/t1"


@pytest.fixture
def files(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A default token file, and another."""
    default = tmp_path / "default"
    default.write_text("from-default\n")
    monkeypatch.setattr(TerminalDefaults, "token_file", classmethod(lambda _cls: default))
    (tmp_path / "other").write_text("from-other\n")
    return tmp_path


def _asked(argv: list[str], monkeypatch: pytest.MonkeyPatch) -> tuple[str | None, str | None]:
    """The host that ``uterm watch`` connects to, and the token it brings."""
    seen: list[WatchApp] = []
    monkeypatch.setattr(WatchApp, "run", lambda app: seen.append(app))
    args = _build_parser().parse_args(["watch", *argv])
    args.func(args)
    [app] = seen
    return urlsplit(app._ws_url).hostname, app._headers.get("Authorization", "").removeprefix("Bearer ") or None


@pytest.mark.parametrize(
    "link",
    [
        LINK,
        "http://10.0.0.1/s/t1",
        "http://0.0.0.0/s/t1",
        "http://[::2]/s/t1",
        "https://localhost.warp.example/s/t1",
        "https://127.0.0.1.warp.example/s/t1",
        "https://localhost@warp.example/s/t1",
        "https://localhost:80@warp.example/s/t1",
        "https://warp.example/s/t1?host=localhost",
    ],
)
def test_a_link_to_another_machine_gets_no_token_from_the_default_file(
    link: str, files: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    assert _asked([link], monkeypatch) == (urlsplit(link).hostname, None)
    assert _asked([link, "--token-file", ""], monkeypatch)[1] is None


@pytest.mark.parametrize("host", ["localhost", "LOCALHOST", "127.0.0.1", "127.8.9.10", "[::1]"])
def test_a_link_to_this_machine_gets_the_token_of_the_default_file(
    host: str, files: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    link = f"http://{host}:8080/s/t1"
    assert _asked([link], monkeypatch) == (urlsplit(link).hostname, "from-default")


@pytest.mark.parametrize(
    ("argv", "host", "token"),
    [
        ([LINK, "--token", "typed"], "warp.example", "typed"),
        ([LINK, "--token-file", "{files}/other"], "warp.example", "from-other"),
        ([LINK, "--token-file", "{files}/default"], "warp.example", "from-default"),
        ([LINK, "--token-file", "{files}/none"], "warp.example", None),
        ([LINK, "--server", "https://mine.example"], "mine.example", "from-default"),
        (["t1", "--server", "https://mine.example"], "mine.example", "from-default"),
    ],
)
def test_what_is_named_is_sent(
    argv: list[str], host: str, token: str | None, files: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    assert _asked([word.format(files=files) for word in argv], monkeypatch) == (host, token)


@pytest.mark.parametrize("status", [301, 302, 303, 307, 308, 403])
async def test_it_asks_once_wherever_it_is_sent(status: int) -> None:
    asked: list[tuple[str, str | None]] = []

    def answer(connection: ServerConnection, request: Request) -> Response:
        asked.append((request.path, request.headers.get("Authorization")))
        response = connection.respond(status, "")
        response.headers["Location"] = "/elsewhere"
        return response

    with serve(lambda _ws: None, "127.0.0.1", 0, process_request=answer) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        port = server.socket.getsockname()[1]
        app = WatchApp(f"ws://127.0.0.1:{port}/first", "t1", headers={"Authorization": "Bearer typed"})
        async with asyncio.timeout(30), app.run_test():
            await app.workers.wait_for_complete()
    assert asked == [("/first", "Bearer typed")]
