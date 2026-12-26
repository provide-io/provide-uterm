#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check the licences of the npm packages that ship: the TypeScript server's and the pages'.

Reads ``package-lock.json`` alone, so nothing has to be installed. A package
that the lock file marks ``dev`` is a tool of this repository and never leaves it.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

# What may be passed on as part of a work under AGPL-3.0-or-later.
ALLOWED = frozenset({"Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "MIT", "MPL-2.0", "PSF-2.0", "Unlicense"})

# Packages whose licence npm does not know or names loosely, with the version
# that was read by hand. Another version has to be read again. argparse calls
# "Python-2.0" what is the licence of Python 2.2 and later, which its own text
# says goes together with the GPL.
READ_BY_HAND = {
    ("node_modules/argparse", "2.0.1"): "PSF-2.0",
    ("node_modules/buildcheck", "0.0.7"): "MIT",
    ("node_modules/cpu-features", "0.0.10"): "MIT",
    ("node_modules/ssh2", "1.17.0"): "MIT",
}


def refused_packages(lock: Path) -> tuple[list[str], int]:
    """The packages of *lock* that may not ship, and how many ship in all."""
    refused: list[str] = []
    count = 0
    for place, package in json.loads(lock.read_text(encoding="utf-8"))["packages"].items():
        if "node_modules/" not in place or package.get("link") or package.get("dev"):
            continue
        count += 1
        version = package["version"]
        licence = READ_BY_HAND.get((place, version)) or package.get("license")
        if licence not in ALLOWED:
            refused.append(f"{place} {version}: {licence or 'states no licence'}")
    return refused, count


def main() -> int:
    refused, count = refused_packages(Path(__file__).resolve().parents[1] / "package-lock.json")
    if refused:
        sys.stderr.write("npm packages that ship, with a licence that is not allowed:\n")
        sys.stderr.writelines(f"  {line}\n" for line in refused)
        sys.stderr.write("Read the licence, then see ALLOWED and READ_BY_HAND in ci/check_npm_licenses.py.\n")
        return 1
    sys.stdout.write(f"npm licence check passed: {count} packages that ship.\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
