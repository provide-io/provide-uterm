#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The onboarding smoke test should only print verified, public progress."""

from __future__ import annotations

import importlib.util
import json
import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest

_SOURCE = Path(__file__).resolve().parents[2] / "scripts/check_onboarding.py"
_SPEC = importlib.util.spec_from_file_location("check_onboarding", _SOURCE)
assert _SPEC is not None and _SPEC.loader is not None
onboard = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(onboard)


def test_doctor_output_preserves_warnings_without_printing_paths(capsys: pytest.CaptureFixture[str]) -> None:
    checks = [
        {"name": name, "status": "WARN" if name == "dev-token" else "PASS", "message": "private path"}
        for name in ("runtime", "pty", "server", "frontend", "port", "dev-token")
    ]
    onboard.report_doctor(json.dumps({"ok": True, "checks": checks}))
    output = capsys.readouterr().out
    assert "private path" not in output
    assert "dev-token WARN" in output
    assert "runtime PASS" in output
    checks.pop()
    with pytest.raises(onboard.OnboardingError):
        onboard.report_doctor(json.dumps({"ok": True, "checks": checks}))


def test_login_link_must_match_the_dashboard_and_origin() -> None:
    origin = "http://localhost"
    assert onboard.ticket_path(origin, origin + "/app/?ticket=demo\n") == "/app/?ticket=demo"
    for line in ("", origin + "/app/", origin + "/app/?ticket=", origin + "/app/?ticket=demo\nextra"):
        with pytest.raises(onboard.OnboardingError):
            onboard.ticket_path(origin, line)


def test_onboarding_isolates_the_development_token(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("UTERM_TEST_MODE", "1")
    monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", "/unused")
    env = onboard.environment(tmp_path)
    assert env["HOME"] == str(tmp_path)
    assert Path(env["UTERM_DEV_TOKEN_PATH"]).parent == tmp_path
    assert "UTERM_TEST_MODE" not in env


def test_failed_check_still_terminates_the_server(tmp_path: Path) -> None:
    env = onboard.environment(tmp_path)
    Path(env["UTERM_DEV_TOKEN_PATH"]).touch()
    with (
        patch.object(onboard.subprocess, "Popen") as launch,
        patch.object(onboard.http.client, "HTTPConnection") as http,
    ):
        process = launch.return_value.__enter__.return_value
        process.poll.return_value = None
        process.wait.side_effect = [subprocess.TimeoutExpired("server", 8), 0]
        http.return_value.getresponse.return_value.status = 200
        with pytest.raises(onboard.OnboardingError, match="dashboard"):
            with onboard.server(["uterm"], env, 0):
                raise onboard.OnboardingError("dashboard")
        process.terminate.assert_called_once_with()
        process.kill.assert_called_once_with()
        assert process.wait.call_count == 2


@pytest.mark.parametrize("backend", onboard.COMMANDS)
def test_reports_only_verified_cli_identity(backend: str, capsys: pytest.CaptureFixture[str]) -> None:
    version = (_SOURCE.parents[1] / "VERSION").read_text().strip()
    expected = f"uterm {version} ({onboard.LANGUAGES[backend]})"
    with patch.object(onboard, "run", return_value=expected + "\r\n") as run:
        onboard.report_version(backend, ["binary"], {})
        assert [call.args[-1] for call in run.call_args_list] == ["--version", "-V"]
        assert capsys.readouterr().out == expected + "\n"
    for results in ([expected + "\nextra"], [expected, "uterm 0.0.0-dev"], ["unexpected binary"]):
        with patch.object(onboard, "run", side_effect=results), pytest.raises(onboard.OnboardingError):
            onboard.report_version(backend, ["binary"], {})
        assert not capsys.readouterr().out


def test_versions_only_uses_no_server_or_socket() -> None:
    with (
        patch.object(onboard, "command", return_value=["uterm"]),
        patch.object(onboard, "report_version") as report,
        patch.object(onboard.socket, "socket") as sock,
        patch.object(onboard, "server") as launch,
    ):
        onboard.check("rust", None, onboard.FRONTEND, versions_only=True)
        report.assert_called_once()
        sock.assert_not_called()
        launch.assert_not_called()
