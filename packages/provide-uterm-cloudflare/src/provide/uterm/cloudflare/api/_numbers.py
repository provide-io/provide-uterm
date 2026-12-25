#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Numbers that callers give."""

from __future__ import annotations

from typing import Any

# What JavaScript, and so the database, can count to.
MAX_INT = 2**53 - 1


def int_or(default: int, val: object, *, min_val: int = -MAX_INT, max_val: int = MAX_INT) -> int:
    """*val* as an ``int`` within the bounds, or *default* if it is none."""
    raw: Any = val
    try:
        return max(min_val, min(int(raw), max_val))
    except (ValueError, TypeError, OverflowError):
        return default
