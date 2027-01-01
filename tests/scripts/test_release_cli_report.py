#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Release smoke checks must reject malformed and incomplete diagnostic output."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

_SCRIPT = Path(__file__).resolve().parents[2] / "ci/check_doctor_report.py"
_NAMES = ["runtime", "pty", "server", "frontend", "port", "dev-token"]


def _check(payload: str) -> int:
    return subprocess.run(
        [sys.executable, "-IB", str(_SCRIPT)],
        input=payload,
        text=True,
        capture_output=True,
        check=False,
        timeout=10,
    ).returncode


def _rows() -> list[dict[str, str]]:
    return [{"name": name, "status": "PASS", "message": "ok"} for name in _NAMES]


def test_installed_cli_can_report_warnings() -> None:
    rows = _rows()
    rows[-1]["status"] = "WARN"
    assert _check(json.dumps({"ok": True, "checks": rows})) == 0


@pytest.mark.parametrize("payload", ["", "invalid", "[]", "{}", '{"ok":true,"checks":[]}'])
def test_empty_or_malformed_report_is_rejected(payload: str) -> None:
    assert _check(payload) == 1


def test_negative_result_is_rejected() -> None:
    assert _check(json.dumps({"ok": False, "checks": _rows()})) == 1


@pytest.mark.parametrize(
    ("key", "value"),
    [("name", "server"), ("status", "FAIL"), ("status", "unknown"), ("message", None), ("message", "  ")],
)
def test_an_inconsistent_success_report_is_rejected(key: str, value: str | None) -> None:
    rows: list[dict[str, str | None]] = [dict(row) for row in _rows()]
    rows[0][key] = value
    assert _check(json.dumps({"ok": True, "checks": rows})) == 1
