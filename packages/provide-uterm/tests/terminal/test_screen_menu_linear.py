#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The default menu pattern is linear, and finds what the backtracking one found."""

from __future__ import annotations

import itertools
import time

import pytest
from hypothesis import given
from hypothesis import strategies as st

from provide.uterm.screen import extract_menu_options

# The pattern the reference used before it was made linear: the oracle.
_BACKTRACKING = r"[<\[\(]([A-Z0-9])[>\]\)]\s+([^<\[\(\n]+?)(?=\s*[<\[\(]|$)"

# Every character class the pattern distinguishes, one or two members each.
_ALPHABET = "<[>)A1x \t\n\x1f\u3000"

# Quadratic work on this many characters takes far longer than the budget even
# when a loaded machine runs the linear scan ten times slower than usual.
_HOSTILE_RUN = 200_000
_BUDGET_S = 5.0


@given(st.text(alphabet=_ALPHABET, max_size=40))
def test_same_options_as_the_backtracking_pattern(screen: str) -> None:
    assert extract_menu_options(screen) == extract_menu_options(screen, _BACKTRACKING)


def test_same_options_for_every_short_tail() -> None:
    """Exhaustive over what can follow a menu key, where the scan decides."""
    for length in range(7):
        for tail in itertools.product("<x \n", repeat=length):
            screen = "<A>" + "".join(tail)
            assert extract_menu_options(screen) == extract_menu_options(screen, _BACKTRACKING), repr(screen)


@pytest.mark.parametrize(
    ("screen", "expected"),
    [
        ("<A>" + " " * _HOSTILE_RUN + "x\ny", []),
        ("<A>" + " " * _HOSTILE_RUN, []),
        ("<A> x" + " " * _HOSTILE_RUN + "y\nz", []),
        ("<A> x" + " " * _HOSTILE_RUN + "\ny", []),
        ("<A> x\n" + " " * _HOSTILE_RUN + "y", []),
        ("<A>" * (_HOSTILE_RUN // 3), []),
        ("<A> x\n" * (_HOSTILE_RUN // 6), [("A", "x")] * (_HOSTILE_RUN // 6)),
    ],
    ids=["run-then-line", "run-only", "run-inside", "run-before-newline", "run-after-newline", "keys", "options"],
)
def test_hostile_runs_are_linear(screen: str, expected: list[tuple[str, str]]) -> None:
    started = time.monotonic()
    assert extract_menu_options(screen) == expected
    assert time.monotonic() - started < _BUDGET_S


def test_a_custom_pattern_is_still_used() -> None:
    assert extract_menu_options("A=Move", r"([A-Z])=(\w+)") == [("A", "Move")]
