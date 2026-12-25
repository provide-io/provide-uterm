#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The numbers that `render` and `cast` take, and the thread that does their work."""

from __future__ import annotations

import asyncio
import re
import sys
from typing import TYPE_CHECKING, ParamSpec, TypeVar

if TYPE_CHECKING:
    from collections.abc import Callable

P = ParamSpec("P")
T = TypeVar("T")

#: The highest speed, which no terminal shows either.
MAX_FPS = 1000.0

_WHOLE = re.compile(r"[0-9]+")
_DECIMAL = re.compile(r"[0-9]+(\.[0-9]*)?|\.[0-9]+")


class FlagError(ValueError):
    """A flag's value that is none; its text is what the user is told."""


def whole_number(flag: str, value: str, highest: int) -> int:
    """The value of *flag*, from 1 to *highest*."""
    if not _WHOLE.fullmatch(value) or not 1 <= int(value) <= highest:
        raise FlagError(f"invalid {flag} value: {value}")
    return int(value)


def speed(flag: str, value: str) -> float:
    """The value of *flag*, above 0 and at most :data:`MAX_FPS`."""
    if not _DECIMAL.fullmatch(value) or not 0 < float(value) <= MAX_FPS:
        raise FlagError(f"invalid {flag} value: {value}")
    return float(value)


async def off_the_loop(work: Callable[P, T], *args: P.args, **kwargs: P.kwargs) -> T:
    """Do *work* on a thread, so that nobody waits for it; a Worker has none."""
    if sys.platform == "emscripten":
        return work(*args, **kwargs)
    return await asyncio.to_thread(work, *args, **kwargs)
