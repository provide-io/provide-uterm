#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The patterns that callers give: to choose events by, or to wait for on a screen.

A search cannot be stopped, and the event loop does nothing else until it is
over. So a pattern is taken only if it cannot take long, whatever it is
searched for in. Like ``_net``, this module needs the standard library only.
"""

from __future__ import annotations

import functools
import math
import re
from typing import Any

_parser: Any = re._parser  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]

# How often a part may match that is repeated without a limit: as often as a
# screen is long, more or less.
_UNLIMITED = 1000
# In how many ways a pattern may be tried from one place on. It is tried from
# every place of the screen.
_MAX_WAYS = 10_000


class CostlyPatternError(ValueError):
    """A pattern that is in order, but may take too long."""


@functools.lru_cache(maxsize=64)
def compile_bounded(pattern: str, max_length: int, flags: int = 0) -> re.Pattern[str]:
    """Compile a pattern that cannot take long; a ``ValueError`` says what is wrong with any other."""
    if len(pattern) > max_length:
        raise ValueError(f"longer than {max_length} characters")
    try:
        parsed = _parser.parse(pattern, flags)
        compiled = re.compile(pattern, flags)
    except (re.error, OverflowError, RecursionError) as exc:
        raise ValueError("not a valid regex") from exc
    ways, length = _effort(parsed)
    if ways > _MAX_WAYS or length > _MAX_WAYS:
        raise CostlyPatternError("may take too long")
    return compiled


def _effort(parsed: Any) -> tuple[float, float]:
    """In how many ways a parsed pattern may be tried, and how long it is.

    Whatever stands one after the other multiplies the ways: if the last part
    does not match, every way of those before it is tried.
    """
    ways, length = 1.0, 0.0
    for operation, argument in parsed:
        more, longer = _effort_of(str(operation), argument)
        ways, length = ways * more, length + longer
    return ways, length


def _effort_of(operation: str, argument: Any) -> tuple[float, float]:
    if operation.endswith("_REPEAT"):
        least, most, repeated = argument
        ways, length = _effort(repeated)
        length = least * max(length, 1.0)
        if ways == 1:
            return min(most - least + 1, _UNLIMITED), length
        # Each time in any of the ways, or not at all. The logarithm is there
        # because the number itself may be too big for a float.
        return math.exp(min(most * math.log(ways + 1), 100.0)), length
    parts = [_effort(part) for part in _parts(argument)]
    if operation in {"BRANCH", "GROUPREF_EXISTS"}:
        return sum(ways for ways, _ in parts), max(length for _, length in parts)
    return math.prod(ways for ways, _ in parts), 1.0 + sum(length for _, length in parts)


def _parts(argument: Any) -> list[Any]:
    """The patterns inside of an operation's argument, however deep in its lists."""
    if isinstance(argument, _parser.SubPattern):
        return [argument]
    if isinstance(argument, tuple | list):
        return [part for item in argument for part in _parts(item)]
    return []
