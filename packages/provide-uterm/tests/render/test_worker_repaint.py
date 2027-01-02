#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker cells and the pen that continues their stream use the same rendition."""

import pyte
from pyte.screens import Char

from provide.uterm.render.buffer import render_cell_rows
from provide.uterm.render.terminal_state import screen_state_suffix


class _Faint(Char):
    __slots__ = ()
    dim = True


class _Concealed(Char):
    __slots__ = ()
    concealed = True


class _FaintConcealed(_Faint):
    __slots__ = ()
    concealed = True


def test_worker_row_preserves_indexed_colours_and_resets_faint_and_conceal_independently() -> None:
    row = {
        0: _FaintConcealed("A", fg="@131", bg="@255", bold=True, italics=True, strikethrough=True),
        1: _Concealed("B", fg="@0"),
        2: _Faint("C", bg="@9"),
        3: Char("D"),
    }
    assert render_cell_rows({0: row}, 4, 1) == [
        "\x1b[0;1;2;3;8;9;38;5;131;48;5;255mA\x1b[0;8;38;5;0mB\x1b[0;2;48;5;9mC\x1b[0mD\x1b[0m"
    ]


def test_late_viewer_recovers_the_current_pen_even_when_the_last_cell_was_plain() -> None:
    screen = pyte.Screen(8, 2)
    screen.draw("X")
    screen.cursor.attrs = _Faint(" ", fg="@131", underscore=True)
    assert screen_state_suffix(screen, charsets=False).endswith("\x1b[0;2;4;38;5;131m\x1b[?25h")
    screen.cursor.attrs = _Concealed(" ", bg="@255", reverse=True)
    assert screen_state_suffix(screen, charsets=False).endswith("\x1b[0;7;8;48;5;255m\x1b[?25h")
    screen.cursor.attrs = Char(" ")
    assert screen_state_suffix(screen, charsets=False).endswith("\x1b[0m\x1b[?25h")
