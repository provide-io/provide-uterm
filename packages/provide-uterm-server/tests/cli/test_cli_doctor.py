#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for the ``uterm doctor`` CLI subcommand."""

from __future__ import annotations

import contextlib
import importlib.metadata
import io
import socket
import sys
from typing import TYPE_CHECKING
from unittest.mock import patch

import pytest

from provide.uterm.cli import _build_parser, main
from provide.uterm.cli.doctor import (
    _check_dev_token_permissions,
    _check_frontend_assets,
    _check_port_available,
    _check_pty_support,
    _check_python_version,
    _check_server_package,
    format_doctor_report,
)

if TYPE_CHECKING:
    from pathlib import Path

pytestmark = pytest.mark.timeout(5)


def _run(argv: list[str]) -> tuple[int, str]:
    out = io.StringIO()
    code = 0
    with contextlib.redirect_stdout(out):
        try:
            main(argv)
        except SystemExit as exc:
            code = int(exc.code or 0)
    return code, out.getvalue()


class TestDoctorCli:
    def test_parser_registers_doctor(self) -> None:
        args = _build_parser().parse_args(["doctor"])
        assert args.command == "doctor"
        assert args.port == 8780
        assert callable(args.func)

        args_custom = _build_parser().parse_args(["doctor", "--port", "9090"])
        assert args_custom.port == 9090

    def test_doctor_happy_path_exits_zero(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(tmp_path / "dev_token"))
        code, out = _run(["doctor", "--port", "0"])
        assert code == 0
        assert "[PASS]" in out
        assert "python" in out
        assert "server" in out
        assert "dev-token" in out

    def test_doctor_exits_one_when_required_check_fails(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(tmp_path / "dev_token"))
        with patch("provide.uterm.cli.doctor._check_python_version") as mock_py:
            from provide.uterm.cli.doctor import DoctorCheck

            mock_py.return_value = DoctorCheck("python", "FAIL", "too old")
            code, out = _run(["doctor", "--port", "0"])
        assert code == 1
        assert "[FAIL]" in out

    def test_check_python_version_fail(self) -> None:
        fake_ver = type("V", (), {"major": 3, "minor": 10, "micro": 9})()
        with patch.object(sys, "version_info", fake_ver):
            res = _check_python_version()
        assert res.status == "FAIL"
        assert "3.10.9" in res.detail

    def test_check_pty_support_unavailable(self) -> None:
        with patch("provide.uterm.cli.doctor.importlib.import_module", side_effect=ImportError("no pty")):
            res = _check_pty_support()
        assert res.status == "WARN"
        assert "PTY unavailable" in res.detail

    def test_check_server_package_missing_and_unknown_version(self) -> None:
        real_import = __import__

        def _fail_fastapi(name: str, *args: object, **kwargs: object) -> object:
            if name == "fastapi":
                raise ImportError("no fastapi")
            return real_import(name, *args, **kwargs)

        with patch("provide.uterm.cli.doctor.importlib.import_module", side_effect=_fail_fastapi):
            res = _check_server_package()
        assert res.status == "FAIL"
        assert "fastapi" in res.detail

        with patch(
            "provide.uterm.cli.doctor.importlib.metadata.version",
            side_effect=importlib.metadata.PackageNotFoundError("provide-uterm-server"),
        ):
            res2 = _check_server_package()
        assert res2.status == "PASS"
        assert "editable/unknown" in res2.detail

    def test_check_frontend_assets_missing_warns(self) -> None:
        with patch(
            "provide.uterm.cli.doctor._validate_frontend_assets",
            side_effect=RuntimeError("missing required frontend assets: hijack.html"),
        ):
            res = _check_frontend_assets()
        assert res.status == "WARN"
        assert "hijack.html" in res.detail

    def test_check_port_in_use_warns(self) -> None:
        listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        port = listener.getsockname()[1]
        try:
            res = _check_port_available(port)
            assert res.status == "WARN"
            assert str(port) in res.detail
        finally:
            listener.close()

    def test_check_dev_token_permissions_states(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        token_file = tmp_path / "dev_token"
        monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(token_file))

        # Absent -> PASS
        assert _check_dev_token_permissions().status == "PASS"

        # 0600 -> PASS
        token_file.write_text("tok")
        token_file.chmod(0o600)
        res_ok = _check_dev_token_permissions()
        assert res_ok.status == "PASS"
        assert "0600" in res_ok.detail

        # 0644 -> WARN
        token_file.chmod(0o644)
        res_warn = _check_dev_token_permissions()
        assert res_warn.status == "WARN"
        assert "0644" in res_warn.detail

        # stat OSError -> WARN
        with patch("pathlib.Path.stat", side_effect=OSError("perm denied")):
            res_err = _check_dev_token_permissions()
        assert res_err.status == "WARN"
        assert "cannot stat" in res_err.detail

    def test_format_doctor_report_empty(self) -> None:
        assert format_doctor_report([]) == ""


@pytest.mark.parametrize("port", ["-1", "65536"])
def test_doctor_port_range(port: str) -> None:
    assert _run(["doctor", "--port", port])[0] == 2


def test_doctor_json() -> None:
    import json

    code, out = _run(["doctor", "--json", "--port", "0"])
    report = json.loads(out)
    assert code == 0 and report["ok"] is True
    assert [row["name"] for row in report["checks"]] == ["runtime", "pty", "server", "frontend", "port", "dev-token"]
    assert all(row["status"] in {"PASS", "WARN"} and row["message"] for row in report["checks"])
