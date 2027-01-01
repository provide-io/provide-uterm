#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check the output from an installed uterm doctor without logging its payload."""

from __future__ import annotations

import json
import sys

_NAMES = ["runtime", "pty", "server", "frontend", "port", "dev-token"]


def healthy(report: object) -> bool:
    if not isinstance(report, dict) or report.get("ok") is not True:
        return False
    rows = report.get("checks")
    if not isinstance(rows, list) or len(rows) != len(_NAMES):
        return False
    return all(
        isinstance(row, dict)
        and row.get("name") == name
        and row.get("status") in ("PASS", "WARN")
        and isinstance(row.get("message"), str)
        and row["message"].strip()
        for name, row in zip(_NAMES, rows, strict=True)
    )


if __name__ == "__main__":
    try:
        valid = healthy(json.load(sys.stdin))
    except ValueError:
        valid = False
    if not valid:
        sys.exit("Installed uterm doctor did not report the six expected checks successfully")
    print("Installed uterm doctor passed")
