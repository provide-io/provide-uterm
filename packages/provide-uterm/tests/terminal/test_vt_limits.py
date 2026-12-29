#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Caps on the state terminal output can grow, and no change below them."""

from __future__ import annotations

from typing import Any

import pyte
import pytest
import unicodedata2
from hypothesis import given
from hypothesis import strategies as st
from provide.uterm._vt_limits import (
    MAX_COMBINING_BYTES,
    MAX_CSI_PARAMS,
    MAX_OSC_BYTES,
    MAX_SAVEPOINTS,
    BoundedScreen,
    BoundedStream,
)
from pyte import charsets

from provide.uterm import emulator as emulator_mod
from provide.uterm.emulator import TerminalEmulator
from provide.uterm.render.buffer import AnsiBuffer

_COLS, _ROWS = 6, 3
_ACUTE = "\u0301"  # two UTF-8 bytes
_VECTOR_ABOVE = "\u20d1"  # three


class _CsiProbe(BoundedScreen):
    """Records the parameters pyte dispatches to SGR."""

    def __init__(self, columns: int, lines: int) -> None:
        super().__init__(columns, lines)
        self.sgr: list[tuple[int, ...]] = []

    def select_graphic_rendition(self, *attrs: int, **_kwargs: Any) -> None:
        self.sgr.append(attrs)


def _fed(text: str) -> _CsiProbe:
    screen = _CsiProbe(_COLS, _ROWS)
    BoundedStream(screen).feed(text)
    return screen


def _state(screen: pyte.Screen) -> dict[str, Any]:
    cells = [[screen.buffer[y][x] for x in range(screen.columns)] for y in range(screen.lines)]
    return {
        "cells": cells,
        "cursor": (screen.cursor.x, screen.cursor.y, screen.cursor.attrs),
        "mode": set(screen.mode),
        "margins": screen.margins,
        "charset": (screen.charset, screen.g0_charset, screen.g1_charset),
        "savepoints": len(screen.savepoints),
        "titles": (screen.title, screen.icon_name),
    }


# Pieces that take the parser through every one of its states, whole and cut
# short, with marks and undrawable characters among the text.
_PIECES = st.sampled_from(
    [
        "a", "Z", "xyzxyzxyz", "\u4f60", "e", _ACUTE, _VECTOR_ABOVE, "\u200b", "\x00", "\x7f", "\u00ad", "é", " ",
        "\x1b", "[", "]", "\\", ";", "?", ">", "$", "#8", "%G", "(0", ")B", "(U", "\x0e", "\x0f", "\x18", "\x1a",
        "\x07", "\x08", "\r", "\n", "\x9b", "\x9c", "\x9d", "0", "1", "2", "7", "09", "12345", "R", "P", "m", "H",
        "\x1b7", "\x1b8", "\x1b[31m", "\x1b[?7l", "\x1b[?7h", "\x1b[4h", "\x1b[2;3r", "\x1b[3;1H", "\x1b]0;t\x07",
        "\x1b]2;a\x1bb\x1b\\", "\x1bM", "\x1bc",
    ]
)  # fmt: skip


@given(chunks=st.lists(st.lists(_PIECES, max_size=12).map("".join), max_size=5), utf8=st.booleans())
def test_streams_within_the_caps_match_plain_pyte(chunks: list[str], utf8: bool) -> None:
    plain, bounded = pyte.Screen(_COLS, _ROWS), BoundedScreen(_COLS, _ROWS)
    streams = (pyte.Stream(plain), BoundedStream(bounded))
    for stream in streams:
        stream.use_utf8 = utf8
    for chunk in chunks:
        raised = []
        for stream in streams:
            try:
                stream.feed(chunk)
            except Exception as exc:  # pyte's own crashes, which the emulator absorbs
                raised.append(type(exc))
        assert len(set(raised)) <= 1
        assert len(raised) in (0, 2)
        assert _state(bounded) == _state(plain)


@pytest.mark.parametrize(
    "text",
    [
        "\x9b31mred\x9b2;2Hx",  # C1 introducers
        "\x9d0;title\x9cok",
        "\x1b]R1\x1b]P2ok",  # whole sequences to pyte
        "\x1b[1$zok",  # one character after "$" is skipped
        "\x1b#8\x1b%Gok\x1b(0q",
        "e\u0301\u200bdropped",  # the run stops at a character with no width
        "\u4f60\u0301e\u0301x",
        "\x1b[?25l\x1b[1 >\rmok",
    ],
)
def test_each_kind_of_sequence_matches_plain_pyte(text: str) -> None:
    plain, bounded = pyte.Screen(_COLS, _ROWS), BoundedScreen(_COLS, _ROWS)
    pyte.Stream(plain).feed(text)
    BoundedStream(bounded).feed(text)
    assert _state(bounded) == _state(plain)


def test_saved_cursors_are_capped_and_the_oldest_goes() -> None:
    screen = _fed("\x1b[1;2H\x1b7\x1b[2;3H" + "\x1b7" * MAX_SAVEPOINTS)
    assert len(screen.savepoints) == MAX_SAVEPOINTS
    assert {(point.cursor.x, point.cursor.y) for point in screen.savepoints} == {(2, 1)}


def test_a_full_stack_of_saved_cursors_loses_nothing() -> None:
    screen = _fed("\x1b[1;2H\x1b7\x1b[2;3H" + "\x1b7" * (MAX_SAVEPOINTS - 1))
    assert (screen.savepoints[0].cursor.x, screen.savepoints[0].cursor.y) == (1, 0)


@pytest.mark.parametrize("terminator", ["\x07", "\x9c", "\x1b\\"])
def test_osc_text_is_capped_and_still_terminated(terminator: str) -> None:
    screen = _fed("\x1b]0;" + "a" * (MAX_OSC_BYTES + 5) + terminator + "ok")
    assert screen.title == "a" * (MAX_OSC_BYTES - 1)  # the separator counts
    assert screen.display[0].rstrip() == "ok"


def test_osc_cap_is_measured_in_bytes_and_skips_only_what_does_not_fit() -> None:
    screen = _fed("\x1b]0;" + "a" * (MAX_OSC_BYTES - 2) + "\u00e9b\x07")
    assert screen.title == "a" * (MAX_OSC_BYTES - 2) + "b"


def test_an_escape_inside_osc_text_counts_too() -> None:
    fits = _fed("\x1b]0;" + "a" * (MAX_OSC_BYTES - 3) + "\x1bz\x07")
    assert fits.title.endswith("a\x1bz")
    over = _fed("\x1b]0;" + "a" * (MAX_OSC_BYTES - 2) + "\x1bz\x07")
    assert over.title == "a" * (MAX_OSC_BYTES - 2)


def test_the_osc_count_restarts_with_each_string() -> None:
    long = "\x1b]0;" + "a" * MAX_OSC_BYTES + "\x07"
    assert _fed(long + "\x1b]0;short\x07").title == "short"


def test_an_unterminated_osc_string_holds_no_more_than_the_cap() -> None:
    stream = BoundedStream(BoundedScreen(_COLS, _ROWS))
    for _ in range(3):
        stream.feed("\x1b]0;" + "a" * MAX_OSC_BYTES)
    assert stream._parser is not None
    assert len(stream._parser.gi_frame.f_locals["param"]) == MAX_OSC_BYTES


@pytest.mark.parametrize("extra", [0, 1, 2, 5000])
def test_csi_parameters_are_capped(extra: int) -> None:
    (params,) = _fed("\x1b[" + "7;" * (MAX_CSI_PARAMS - 1 + extra) + "9m").sgr
    assert len(params) == MAX_CSI_PARAMS
    assert params[-1] == (7 if extra else 9)


def test_the_parameter_count_restarts_with_each_sequence() -> None:
    assert _fed("\x1b[" + ";" * 5000 + "m\x1b[1;2m").sgr[-1] == (1, 2)


@pytest.mark.parametrize(
    ("digits", "value"),
    [
        ("9" * 5000, 9999),
        ("0" * 5000 + "31", 31),
        ("10000", 9999),
        ("9999", 9999),
        ("0", 0),
        ("007", 7),
        ("100", 100),
    ],
)
def test_long_parameters_keep_their_value(digits: str, value: int) -> None:
    """pyte collected every digit, and int() raises past 4300 of them."""
    assert _fed(f"\x1b[{digits};4m").sgr == [(value, 4)]


@pytest.mark.parametrize("digit", ["\u00b2", "\u0663", "\u2460"])
def test_a_digit_that_is_not_ascii_ends_the_sequence(digit: str) -> None:
    screen = _fed(f"\x1b[1{digit}mok")
    assert screen.sgr == []
    assert screen.display[0].rstrip() == "mok"


def test_the_emulator_survives_a_cp437_superscript_parameter() -> None:
    emulator = TerminalEmulator(20, 6)
    emulator.process(b"\x1b[\xfdmok")
    assert emulator.get_snapshot()["screen"].startswith("mok")


@pytest.mark.parametrize(
    ("mark", "kept"),
    [(_ACUTE, MAX_COMBINING_BYTES // 2), (_VECTOR_ABOVE, MAX_COMBINING_BYTES // 3)],
)
def test_marks_on_one_cell_are_capped(mark: str, kept: int) -> None:
    assert _fed("x" + mark * 5000 + "y").buffer[0][0].data == "x" + mark * kept


def test_a_smaller_mark_still_fits_after_a_larger_one_does_not() -> None:
    pile = _VECTOR_ABOVE * (MAX_COMBINING_BYTES // 3 - 1)  # leaves four bytes
    screen = _fed("x" + pile + _ACUTE + _VECTOR_ABOVE + _ACUTE + _ACUTE)
    assert screen.buffer[0][0].data.count(_ACUTE) == 2
    assert screen.buffer[0][0].data.count(_VECTOR_ABOVE) == len(pile)


@pytest.mark.parametrize("before", ["abcdef", "abcdef\r\n", "abcdef\x1b[?7l"])
def test_the_cap_holds_at_the_end_of_a_line(before: str) -> None:
    """A mark after a full line lands on its last cell, whether or not it wraps."""
    screen = _fed(before + _ACUTE * 5000)
    assert screen.buffer[0][5].data == "f" + _ACUTE * (MAX_COMBINING_BYTES // 2)


def test_marks_with_no_cell_before_them_are_ignored() -> None:
    screen = _fed(_ACUTE * 3 + "a")
    assert screen.display[0].rstrip() == "a"
    assert set(screen.buffer) <= set(range(_ROWS))


def test_no_character_set_maps_onto_a_combining_mark() -> None:
    """draw() looks for marks before the character set is applied."""
    for table in charsets.MAPS.values():
        assert not any(unicodedata2.combining(char) for char in table)


def test_both_pyte_wrappers_are_bounded() -> None:
    for wrapper in (TerminalEmulator(_COLS, _ROWS), AnsiBuffer(_COLS, _ROWS)):
        assert isinstance(wrapper._screen, BoundedScreen)
        assert isinstance(wrapper._stream, BoundedStream)
    assert issubclass(emulator_mod._TolerantScreen, BoundedScreen)
