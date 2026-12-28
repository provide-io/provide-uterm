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
    # The vendor notice after collection also starts with "packages/".
    files = (
        line.split("::", 1)[0] for line in listed.stdout.splitlines() if line.startswith("packages/") and "::" in line
    )
    with_browser = ["playwright" in file for file in files]
    assert any(with_browser) and not all(with_browser)
    assert with_browser == sorted(with_browser)


@pytest.mark.parametrize("select_browser", [False, True])
def test_core_and_browser_jobs_select_their_own_tests(select_browser: bool) -> None:
    """Use a browser file that relies on the directory hook for its marker."""
    plain = "tests/test_package_lazy_attr.py"
    pages = "tests/playwright/test_server.py"
    listed = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "--collect-only",
            "--no-cov",
            "-qq",
            *(["-m", "playwright"] if select_browser else []),
            plain,
            pages,
        ],
        cwd=REPOSITORY_ROOT / "packages" / "provide-uterm",
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert listed.returncode == 0, listed.stdout + listed.stderr
    files = {line.split("::", 1)[0] for line in listed.stdout.splitlines() if line.startswith("tests/")}
    assert files == {pages if select_browser else plain}
