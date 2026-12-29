#!/usr/bin/env python
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Run the package's memory regression suite and list its analysis commands."""

from __future__ import annotations

import shlex
import subprocess  # nosec
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / "packages" / "provide-uterm"
SUITE = PACKAGE / "tests" / "memray"
OUTPUT = PACKAGE / "memray-output"


def main() -> int:
    """Use the same workloads, tracing options and allocation limits as CI."""
    result = subprocess.run(
        ["uv", "run", "pytest", str(SUITE), "-m", "memray", "-v", "--tb=short", "--no-cov"],
        cwd=ROOT,
        check=False,
    )
    if result.returncode:
        return result.returncode

    reports = [OUTPUT / f"{test.stem.removeprefix('test_')}.bin" for test in sorted(SUITE.glob("test_*_stress.py"))]
    for report in reports:
        if not report.is_file():
            print(f"Missing memory profile {report}", file=sys.stderr)
            return 1
    for report in reports:
        for action in ("flamegraph", "stats"):
            print(shlex.join(["memray", action, str(report)]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
