#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The page ``uterm proxy`` serves beside its WebSocket.

The build is faked: it is gitignored output, and its names change. That the page
works with a real one is what
``packages/provide-uterm/tests/playwright/test_terminal_proxy.py`` shows.
"""

from __future__ import annotations

import html
import re
from typing import TYPE_CHECKING, Any
from unittest.mock import MagicMock, patch

import pytest
from starlette.testclient import TestClient

from provide.uterm.cli import main
from provide.uterm.server import ui

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

    from fastapi import FastAPI

pytestmark = pytest.mark.timeout(5)

_MANIFEST = {
    "terminal.html": {"file": "assets/page.js", "css": ["assets/page-A.css", "assets/page-B.css"]},
    "src/terminal.ts": {"file": "assets/terminal_script-A.js"},
}


@pytest.fixture(autouse=True)
def _reset_vanilla_cache() -> Iterator[None]:
    yield
    ui._vanilla_manifest = None
    ui._vanilla_manifest_loaded = False


def _proxy_app(frontend: Path, manifest: dict[str, Any] | None, *more: str) -> FastAPI:
    """The app ``uterm proxy`` hands to uvicorn when this is the frontend's build."""
    ui._vanilla_manifest = manifest
    ui._vanilla_manifest_loaded = True
    uvicorn = MagicMock()
    with patch.dict("sys.modules", {"uvicorn": uvicorn}), patch("provide.uterm.cli._FRONTEND_DIR", frontend):
        main(["proxy", "bbs.example.com", "23", *more])
    app: FastAPI = uvicorn.run.call_args.args[0]
    return app


def test_every_file_the_page_loads_is_there(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    names = ("assets/page-A.css", "assets/page-B.css", "assets/terminal_script-A.js")
    (tmp_path / "assets").mkdir()
    for name in names:
        (tmp_path / name).write_text(name)

    client = TestClient(_proxy_app(tmp_path, _MANIFEST))
    assert "  terminal   http://0.0.0.0:8765/\n" in capsys.readouterr().out

    page = client.get("/")
    assert page.status_code == 200
    assert "<title>uterm \u2014 bbs.example.com:23</title>" in page.text
    local = [link for link in re.findall(r"(?:src|href)='([^']+)'", page.text) if link.startswith("/")]
    assert local == [f"/static/{name}" for name in names]
    for link in local:
        file = client.get(link)
        assert (file.status_code, file.text) == (200, link.removeprefix("/static/"))
    for script in ("/lib/xterm.js'", "/lib/addon-fit.js'"):
        assert script in page.text


def test_the_page_opens_a_terminal_on_the_path_as_data(tmp_path: Path) -> None:
    path = "/ws/</script>'\"&"
    page = TestClient(_proxy_app(tmp_path, _MANIFEST, "--path", path)).get("/").text
    # It neither ends the element nor the string it is in.
    assert r'''"wsUrl": "/ws/\u003c/script>'\"&"''' in page
    assert html.escape(path) not in page
    assert "document.createElement('uterm-terminal')" in page
    assert "terminal.connect();" in page


def test_a_page_without_styles_of_its_own_still_opens(tmp_path: Path) -> None:
    script = {"src/terminal.ts": _MANIFEST["src/terminal.ts"]}
    page = TestClient(_proxy_app(tmp_path, script)).get("/")
    assert page.status_code == 200
    assert "/static/assets/terminal_script-A.js" in page.text


@pytest.mark.parametrize("manifest", [None, {}, {"src/terminal.ts": "x"}, {"src/terminal.ts": {"css": []}}])
def test_without_a_build_there_is_the_socket_and_no_page(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], manifest: dict[str, Any] | None
) -> None:
    client = TestClient(_proxy_app(tmp_path, manifest))
    shown = capsys.readouterr()
    assert "terminal   http" not in shown.out
    assert f"no terminal page: no frontend build in {tmp_path}" in shown.err
    assert client.get("/").status_code == 404
    assert client.get("/static/terminal.js").status_code == 404
