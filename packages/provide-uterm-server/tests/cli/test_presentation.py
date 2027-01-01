#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Presentation stays legible in a terminal and safe to pipe to another tool."""

from __future__ import annotations

import re
from importlib.metadata import PackageNotFoundError, version
from io import StringIO
from unittest.mock import patch

import pytest
from textual.widgets import DataTable, Static

from provide.uterm.cli import _build_parser, _HelpParser, main
from provide.uterm.cli._watch_app import WatchApp


class _Terminal(StringIO):
    def isatty(self) -> bool:
        return True


@pytest.mark.parametrize("flag", ["--version", "-V"])
def test_root_version_reports_the_installed_server(flag: str, capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as result:
        main([flag])
    assert result.value.code == 0
    stdout, stderr = capsys.readouterr()
    assert stdout == f"uterm {version('provide-uterm-server')} (Python)\n"
    assert stderr == ""


def test_version_from_source_without_distribution_metadata(capsys: pytest.CaptureFixture[str]) -> None:
    with (
        patch("sys.argv", ["uterm", "--version"]),
        patch("importlib.metadata.version", side_effect=PackageNotFoundError),
        pytest.raises(SystemExit) as result,
    ):
        main()
    assert result.value.code == 0
    assert capsys.readouterr().out == "uterm unknown (Python)\n"


@pytest.mark.parametrize("minor", [13, 14])
def test_help_parser_only_disables_builtin_color_when_supported(minor: int) -> None:
    with (
        patch("provide.uterm.cli.sys") as cli_sys,
        patch("argparse.ArgumentParser.__init__", return_value=None) as init,
    ):
        cli_sys.version_info = (3, minor)
        _HelpParser(prog="uterm")
    if minor == 14:
        init.assert_called_once_with(prog="uterm", color=False)
    else:
        init.assert_called_once_with(prog="uterm")


def test_cli_color_is_optional_and_preserves_plain_help(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("TERM", "xterm-256color")
    monkeypatch.setenv("COLORTERM", "truecolor")
    monkeypatch.delenv("NO_COLOR", raising=False)
    parser = _build_parser()
    plain = StringIO()
    parser.print_help(plain)
    text = plain.getvalue()
    assert "\x1b" not in text
    assert "uTerm" in text and "uterm server --host 127.0.0.1" in text
    assert "http://127.0.0.1:27780/api/health" in text
    assert "demo shell" in text
    assert "-V, --version" in text
    assert text.index("Start on this computer") < text.index("Share through an existing server")
    assert text.index("    server") < text.index("    proxy")

    color = _Terminal()
    parser.print_help(color)
    assert "\x1b[1;38;2;134;239;193muTerm\x1b[0m" in color.getvalue()
    assert "\x1b[38;2;138;202;255m    share" in color.getvalue()
    assert re.sub(r"\x1b\[[0-9;]+m", "", color.getvalue()) == text

    monkeypatch.setenv("NO_COLOR", "1")
    muted = _Terminal()
    parser.print_help(muted)
    assert muted.getvalue() == text

    monkeypatch.delenv("NO_COLOR")
    monkeypatch.setenv("TERM", "dumb")
    dumb = _Terminal()
    parser.print_help(dumb)
    assert dumb.getvalue() == text


def test_nested_help_uses_basic_ansi_without_truecolor(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("NO_COLOR", raising=False)
    monkeypatch.delenv("COLORTERM", raising=False)
    monkeypatch.setenv("TERM", "xterm")
    tty = _Terminal()
    monkeypatch.setattr("sys.stdout", tty)
    with pytest.raises(SystemExit) as result:
        main(["share", "--help"])
    assert result.value.code == 0
    assert "\x1b[1;32musage:" in tty.getvalue()
    assert "\x1b[36m  --server" in tty.getvalue()


async def test_filter_and_selected_request_follow_live_responses() -> None:
    app = WatchApp(ws_url="ws://localhost", tunnel_id="demo")
    with patch.object(app, "_connect_ws"):
        async with app.run_test(size=(88, 24)) as pilot:
            pane = app.query_one("#detail-pane", Static)
            bar = app.query_one("#status-bar", Static)
            assert "No connection yet" in str(pane.render())
            app._connected = True
            app._update_status()
            assert "Waiting for traffic" in str(pane.render())
            app._handle_frame({"type": "http_req", "id": "1", "method": "GET", "url": "/[test]"})
            assert "Enter" in str(pane.render())
            await pilot.press("enter")
            assert "/[test]" in str(pane.render())
            app._handle_frame({"type": "http_res", "id": "1", "status": 200, "duration_ms": 0})
            assert "0ms" in str(pane.render())
            assert "Connected  1 request " in str(bar.render())
            app._connected = False
            app._update_status()
            assert "Disconnected" in str(bar.render())
            assert "/[test]" in str(pane.render())
            assert "0ms" in str(pane.render())
            await pilot.press("f", "f")
            assert "0/1 request " in str(bar.render())
            assert "POST" in str(bar.render())
            assert "No matching requests" in str(pane.render())
            assert app.query_one("#request-table", DataTable).row_count == 0
