#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for the ``uterm open`` CLI subcommand."""

from __future__ import annotations

import contextlib
import io
import json
import urllib.error
from typing import TYPE_CHECKING
from unittest.mock import MagicMock, patch

import pytest

from provide.uterm.cli import _build_parser, main

if TYPE_CHECKING:
    from pathlib import Path

pytestmark = pytest.mark.timeout(5)


def _run(argv: list[str]) -> tuple[int, str, str]:
    out = io.StringIO()
    err = io.StringIO()
    code = 0
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            main(argv)
        except SystemExit as exc:
            code = int(exc.code or 0)
    return code, out.getvalue(), err.getvalue()


def _mock_urlopen_json(payload: dict[str, object]) -> MagicMock:
    resp = MagicMock()
    resp.read.return_value = json.dumps(payload).encode()
    resp.__enter__.return_value = resp
    resp.__exit__.return_value = False
    return resp


class TestOpenCli:
    def test_parser_defaults(self) -> None:
        args = _build_parser().parse_args(["open"])
        assert args.command == "open"
        assert args.url == "http://127.0.0.1:8780"
        assert args.token is None
        assert args.no_browser is False

    def test_open_with_dev_token_launches_browser(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        token_file = tmp_path / "dev_token"
        token_file.write_text("my-jwt-token")
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(token_file))

        mock_resp = _mock_urlopen_json({"ticket": "abc", "url": "/app/?ticket=abc", "expires_in": 120})
        with (
            patch("urllib.request.OpenerDirector.open", return_value=mock_resp),
            patch("webbrowser.open") as mock_open,
        ):
            code, out, err = _run(["open"])

        assert code == 0
        assert err == ""
        assert out.strip() == "http://127.0.0.1:8780/app/?ticket=abc"
        mock_open.assert_called_once_with("http://127.0.0.1:8780/app/?ticket=abc")

    def test_open_no_browser_prints_without_launching(self) -> None:
        mock_resp = _mock_urlopen_json({"ticket": "xyz", "url": "/app/?ticket=xyz"})
        with (
            patch("urllib.request.OpenerDirector.open", return_value=mock_resp),
            patch("webbrowser.open") as mock_open,
        ):
            code, out, _ = _run(["open", "--token", "explicit-tok", "--no-browser"])

        assert code == 0
        assert out.strip() == "http://127.0.0.1:8780/app/?ticket=xyz"
        mock_open.assert_not_called()

    def test_open_missing_token_exits_one(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(tmp_path / "missing"))
        code, _, err = _run(["open"])
        assert code == 1
        assert "no dev token" in err

    def test_open_rejects_non_loopback_url(self) -> None:
        code, _, err = _run(["open", "--url", "https://example.com", "--token", "tok"])
        assert code == 1
        assert "loopback" in err

    def test_open_handles_http_error_url_error_and_bad_payload(self) -> None:
        http_err = urllib.error.HTTPError(
            "http://127.0.0.1:8780/auth/ticket", 401, "Unauthorized", {}, io.BytesIO(b"nope")
        )
        with patch("urllib.request.OpenerDirector.open", side_effect=http_err):
            code, _, err = _run(["open", "--token", "tok", "--no-browser"])
        assert code == 1
        assert "HTTP 401" in err and "nope" not in err

        with patch("urllib.request.OpenerDirector.open", side_effect=urllib.error.URLError("connection refused")):
            code2, _, err2 = _run(["open", "--token", "tok", "--no-browser"])
        assert code2 == 1
        assert "cannot reach server" in err2

        bad_resp = _mock_urlopen_json({"ticket": "abc"})
        with patch("urllib.request.OpenerDirector.open", return_value=bad_resp):
            code3, _, err3 = _run(["open", "--token", "tok", "--no-browser"])
        assert code3 == 1
        assert "missing ticket url" in err3


def test_open_url_contract() -> None:
    from pathlib import Path

    cases = json.loads((Path(__file__).resolve().parents[3] / "provide-uterm-ts/testdata/open_golden.json").read_text())
    for base in cases["invalid_bases"]:
        with patch("urllib.request.OpenerDirector.open") as request:
            code, _, err = _run(["open", "--url", base, "--token", "test", "--no-browser"])
            assert code == 1 and "loopback" in err
            request.assert_not_called()
    for path in cases["invalid_paths"]:
        with patch("urllib.request.OpenerDirector.open", return_value=_mock_urlopen_json({"url": path})):
            code, _, _ = _run(["open", "--token", "test", "--no-browser"])
            assert code == 1


def test_open_declines_redirect_without_a_second_request() -> None:
    response = MagicMock(code=302, msg="Found", info=lambda: {"location": "/other"})
    with patch("urllib.request.HTTPHandler.http_open", return_value=response) as send:
        code, out, err = _run(["open", "--token", "test", "--no-browser"])
    send.assert_called_once()
    assert code == 1 and not out and "HTTP 302" in err


@pytest.mark.parametrize("length", [4096, 4097])
def test_open_ticket_response_size_limit(length: int) -> None:
    response = _mock_urlopen_json({"url": "/app/?ticket=demo"})
    response.read.return_value = response.read.return_value.ljust(length)
    with patch("urllib.request.OpenerDirector.open", return_value=response):
        code, out, err = _run(["open", "--token", "test", "--no-browser"])
    response.read.assert_called_once_with(4097)
    if length == 4096:
        assert code == 0 and out.strip().endswith("/app/?ticket=demo")
    else:
        assert code == 1 and not out and "too large" in err
