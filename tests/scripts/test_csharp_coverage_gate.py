#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Coverlet reports can use different checkout roots for the same assembly."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

_GATE = Path(__file__).resolve().parents[2] / "packages/provide-uterm-csharp/ci/coverage_gate.py"
_SOURCE = "packages/provide-uterm-csharp/src/Provide.Uterm"


def _report(directory: Path, source: str, name: str, hits: int) -> None:
    directory.mkdir()
    (directory / "coverage.cobertura.xml").write_text(
        f'<coverage><sources><source>{source}</source></sources><class filename="{name}">'
        f'<lines><line number="10" hits="{hits}"/></lines></class></coverage>',
        encoding="utf-8",
    )


def test_isolated_report_covers_only_the_same_file(tmp_path: Path) -> None:
    _report(tmp_path / "host", "/", f"checkout/{_SOURCE}/Pty/Account.cs", 0)
    _report(tmp_path / "image", f"/_/{_SOURCE}/", "Pty/Account.cs", 1)
    command = [sys.executable, str(_GATE), str(tmp_path), "100"]
    merged = subprocess.run(command, check=True, capture_output=True, text=True)
    assert "(1/1)" in merged.stdout

    _report(tmp_path / "other", "/", f"checkout/{_SOURCE}/Server/Account.cs", 0)
    missed = subprocess.run(command, check=False, capture_output=True, text=True)
    assert missed.returncode == 1
    assert "(1/2)" in missed.stdout
