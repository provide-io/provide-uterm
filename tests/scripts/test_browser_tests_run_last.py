#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser's event loop runs on in the thread of the tests, so no other test may follow one."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

REPOSITORY_ROOT = Path(__file__).resolve().parents[2]


@pytest.mark.parametrize("seed", [1, 2])
def test_whatever_opens_a_browser_runs_after_everything_else(seed: int) -> None:
    """Of all tests: with less of them the hooks run in another order."""
    listed = subprocess.run(
        [sys.executable, "-m", "pytest", "--collect-only", "-q", f"--randomly-seed={seed}"],
        cwd=REPOSITORY_ROOT,
        capture_output=True,
        text=True,
        timeout=120,
        check=True,
    )
    with_browser = ["playwright" in line for line in listed.stdout.splitlines() if line.startswith("packages/")]
    assert any(with_browser)
    assert with_browser == sorted(with_browser)
