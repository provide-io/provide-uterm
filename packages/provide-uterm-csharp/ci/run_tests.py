#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Run ``dotnet test`` and fail if it ran no test.

``dotnet test`` ends with 0 when its filter matches nothing, and with
``--no-build`` also when there is no test assembly: in a tree that was never
built `make test` printed seven headings and passed. So the number of tests is
read from the results file of the run.

Usage: run_tests.py DOTNET test [OPTIONS] [-- XUNIT OPTIONS]
"""

from __future__ import annotations

import subprocess  # nosec
import sys
import tempfile
from pathlib import Path

from trx import read_results

_RESULTS = "run_tests.trx"


def main(argv: list[str]) -> int:
    options, separator, rest = argv, [], []
    if "--" in argv:
        at = argv.index("--")
        options, separator, rest = argv[:at], ["--"], argv[at + 1 :]
    with tempfile.TemporaryDirectory() as directory:
        results = Path(directory) / _RESULTS
        # An absolute name: the coverage run has a results directory of its own.
        command = [*options, "--logger", f"trx;LogFileName={results}", *separator, *rest]
        code = subprocess.run(command, check=False).returncode  # nosec
        if code != 0:
            return code if code > 0 else 1
        run = read_results(results)
    if run.broken or run.executed == 0:
        why = run.broken or "0 tests"
        print(f"FAIL: no test ran ({why}). Is the test project built, and does the filter match?", file=sys.stderr)
        return 1
    print(f"{run.executed} tests ran")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
