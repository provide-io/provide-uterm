#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check the raw Go statement gate without building any Go binaries."""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

import pytest

_GATE = Path(__file__).resolve().parents[2] / "packages/provide-uterm-go/ci/coverage.awk"


@pytest.mark.parametrize(
    ("rows", "minimum", "passes"),
    [
        ("ok.go:1.1,2.2 5 3", "100.0", True),
        ("ok.go:1.1,2.2 9999 1\nmiss.go:3.1,4.2 1 0", "100.0", False),
        ("ok.go:1.1,2.2 99 1\nmiss.go:3.1,4.2 1 0", "99", True),
        ("ok.go:1.1,2.2 1 1\nempty.go:3.1,4.2 0 0", "100", True),
        ("ok.go:1.1,2.2 1 1\nbad", "100", False),
        ("ok.go:1.1,2.2 1 1", "invalid", False),
        ("", "100", False),
    ],
)
def test_go_statement_threshold(rows: str, minimum: str, passes: bool) -> None:
    awk = shutil.which("awk")
    if not awk:
        pytest.skip("Go coverage gate requires awk")
    result = subprocess.run(
        [awk, "-v", f"minimum={minimum}", "-f", str(_GATE)],
        input=f"mode: atomic\n{rows}\n",
        text=True,
        capture_output=True,
        check=False,
    )
    assert result.returncode == (0 if passes else 1), result.stdout + result.stderr
