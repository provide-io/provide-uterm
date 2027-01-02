#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""ANSI SGR rendering utilities for pyte-backed terminal emulation.

Provides :class:`AnsiBuffer` — a thin wrapper around a pyte ``Screen`` and
``Stream`` that accepts raw bytes, feeds them through the terminal emulator,
and re-renders the virtual screen as a list of ANSI-styled strings suitable
for output to a real terminal.

Requires the ``emulator`` optional extra
(``pip install 'provide-uterm[emulator]'``).
"""

from __future__ import annotations

from typing import Any

from provide.uterm._vt_limits import BoundedScreen, BoundedStream
from wcwidth import wcwidth

from provide.uterm import _unicode  # noqa: F401  (pins the Unicode data pyte composes with)

# ---------------------------------------------------------------------------
# ANSI escape constants
# ---------------------------------------------------------------------------

ANSI_RESET = "\x1b[0m"
ANSI_HIDE_CURSOR = "\x1b[?25l"
ANSI_SHOW_CURSOR = "\x1b[?25h"
ANSI_ALT_SCREEN = "\x1b[?1049h"
ANSI_EXIT_ALT = "\x1b[?1049l"


def move_to(row: int, col: int) -> str:
    """Return the CSI sequence to position the cursor at *row*, *col* (1-based)."""
    return f"\x1b[{row};{col}H"


def clear_screen() -> str:
    """Return the CSI sequence to erase the entire screen."""
    return "\x1b[2J"


# ---------------------------------------------------------------------------
# 16-color name -> SGR code mappings
# ---------------------------------------------------------------------------

FG_CODES: dict[str, int] = {
    "black": 30,
    "red": 31,
    "green": 32,
    "yellow": 33,
    # pyte's name for SGR 33 / 43 (and 93 / 103): console_codes(4) calls it brown.
    "brown": 33,
    "blue": 34,
    "magenta": 35,
    "cyan": 36,
    "white": 37,
    "brightblack": 90,
    "brightred": 91,
    "brightgreen": 92,
    "brightyellow": 93,
    "brightbrown": 93,
    "brightblue": 94,
    "brightmagenta": 95,
    "brightcyan": 96,
    "brightwhite": 97,
}

BG_CODES: dict[str, int] = {
    "black": 40,
    "red": 41,
    "green": 42,
    "yellow": 43,
    "brown": 43,
    "blue": 44,
    "magenta": 45,
    "cyan": 46,
    "white": 47,
    "brightblack": 100,
    "brightred": 101,
    "brightgreen": 102,
    "brightyellow": 103,
    "brightbrown": 103,
    "brightblue": 104,
    "brightmagenta": 105,
    # pyte's BG_AIXTERM spells SGR 105 this way; matched as spelled.
    "bfightmagenta": 105,
    "brightcyan": 106,
    "brightwhite": 107,
}


# ---------------------------------------------------------------------------
# Shared per-cell SGR render loop
# ---------------------------------------------------------------------------

#: A cell's rendered style:
#: ``(fg, bg, bold, underscore, reverse, blink, italics, strikethrough, dim, concealed)``.
CellStyle = tuple[str, str, bool, bool, bool, bool, bool, bool, bool, bool]

_DEFAULT_STYLE: CellStyle = ("default", "default", False, False, False, False, False, False, False, False)


def cell_style(cell: Any) -> CellStyle:
    """The style tuple :func:`style_to_sgr` takes, read from a pyte cell."""
    return (
        cell.fg or "default",
        cell.bg or "default",
        bool(cell.bold),
        bool(getattr(cell, "underscore", False)),
        bool(getattr(cell, "reverse", False)),
        bool(getattr(cell, "blink", False)),
        bool(getattr(cell, "italics", False)),
        bool(getattr(cell, "strikethrough", False)),
        bool(getattr(cell, "dim", False)),
        bool(getattr(cell, "concealed", False)),
    )


#: Drawn where a cell holds the empty second half of a wide character whose
#: first half is gone, to recreate that cell: see :func:`_render_row`. Any wide
#: character would do; this one is blank should a terminal ever show it.
_PLACEHOLDER = "\u3000"


def _cell_at(row: dict[int, Any], x: int) -> tuple[str, CellStyle]:
    """The text and style of a cell, an absent one being a blank default cell."""
    cell = row.get(x)
    if cell is None:
        return " ", _DEFAULT_STYLE
    return cell.data, cell_style(cell)


def _is_second_half(text: str) -> bool:
    """Whether a cell holds what a wide character's second cell does: nothing, or marks."""
    return text == "" or wcwidth(text[0]) == 0


def _render_row(row: dict[int, Any], cols: int) -> str:
    """Render one row so that drawing it on a fresh row recreates every cell.

    A wide character is drawn once and takes two cells; the cell after it is
    recreated by drawing it, so nothing is written for that cell. Writing a
    space there, as this once did, made every wide character a column wider on
    the terminal it was drawn on, and a row holding one overflowed. Combining
    marks that joined that second cell are written straight after the wide
    character, which joins them to it again; marks joined to the wide
    character itself are written with the column set back onto its second
    cell, which joins them to the wide character instead.

    Two cells cannot be recreated by drawing left to right, and get a cursor
    move. A wide character whose second half was overwritten is drawn, and
    the column is then set back onto that half (CHA, not CUB: from the
    deferred wrap at the last column CUB steps one further). A second half
    whose first half is gone (overwritten, or deleted) is recreated the way
    the stream made it: a placeholder wide character drawn in its style, its
    marks joined to it, and the placeholder's first half deleted (DCH). In the
    last column, where a wide character has no second half, the placeholder is
    drawn one column left instead, and the cell there drawn again over its
    first half. That needs the cell before it to be drawable, so one
    arrangement is left blank: such a cell in the last column right after
    another second half (a wide character's, or another such cell). Any
    marks in it are lost with it.

    A cell with marks written into the last column is written with autowrap
    off: the marks join the cell before the cursor, which then rests past the
    last column, and with autowrap on they would first wrap to the next row.
    """
    parts: list[str] = []
    last_style: CellStyle | None = None

    def put(text: str, style: CellStyle) -> None:
        nonlocal last_style
        if style != last_style:
            parts.append(style_to_sgr(*style))
            last_style = style
        parts.append(text)

    def put_cell(text: str, style: CellStyle, x: int) -> None:
        # Marks join the cell before the cursor. Into the last column (x) the
        # cursor then rests past it, where autowrap would first move to the
        # next row, so it is off while a cell with marks is written there.
        if not text:
            return
        if x == cols - 1 and (len(text) > 1 or wcwidth(text[0]) == 0):
            parts.append("\x1b[?7l")
            put(text, style)
            parts.append("\x1b[?7h")
        else:
            put(text, style)

    x = 0
    while x < cols:
        data, style = _cell_at(row, x)
        if _is_second_half(data):
            if x + 1 < cols:
                put(_PLACEHOLDER, style)
                put_cell(data, style, x + 1)
                parts.append(f"\x1b[{x + 1}G\x1b[P\x1b[C")
            elif x > 0:
                before, before_style = _cell_at(row, x - 1)
                if not _is_second_half(before):
                    parts.append(f"\x1b[{x}G")
                    put(_PLACEHOLDER, style)
                    put_cell(data, style, x)
                    parts.append(f"\x1b[{x}G")
                    put_cell(before, before_style, x - 1)
            x += 1
            continue
        if x + 1 == cols or wcwidth(data[0]) != 2:
            put_cell(data, style, x)
            x += 1
            continue
        # A wide character with a cell after it. Its own marks are written
        # with the cursor back on that cell, which joins them to the wide
        # character rather than to it.
        put(data[0], style)
        own = data[1:]
        after, after_style = _cell_at(row, x + 1)
        if _is_second_half(after):
            put_cell(after, after_style, x + 1)
            if own:
                parts.append(f"\x1b[{x + 2}G")
                put(own, style)
                if x + 2 < cols:
                    parts.append(f"\x1b[{x + 3}G")
            x += 2
        else:
            parts.append(f"\x1b[{x + 2}G")
            if own:
                put(own, style)
            x += 1
    parts.append(ANSI_RESET)
    return "".join(parts)


def render_cell_rows(buffer: Any, cols: int, rows: int) -> list[str]:
    """Render a pyte per-cell style *buffer* to ANSI-styled row strings.

    Walks the ``rows`` x ``cols`` grid, emitting an SGR escape sequence
    whenever the style changes between adjacent cells. Each row ends with
    ``ANSI_RESET`` so a downstream consumer starts from a clean state. Drawn
    on fresh rows, the rows recreate the buffer: see :func:`_render_row`.

    Shared by :meth:`AnsiBuffer.render_lines` and
    ``TerminalEmulator.ansi_screen``.
    """
    return [_render_row(buffer.get(y, {}), cols) for y in range(rows)]


# ---------------------------------------------------------------------------
# AnsiBuffer — pyte Screen + Stream wrapper
# ---------------------------------------------------------------------------


class AnsiBuffer:
    """Virtual terminal backed by a pyte ``Screen``.

    Feed raw bytes with :meth:`feed` and retrieve ANSI-styled output lines
    with :meth:`render_lines`.
    """

    def __init__(self, cols: int, rows: int) -> None:
        self._screen = BoundedScreen(cols, rows)
        self._stream = BoundedStream(self._screen)

    def resize(self, cols: int, rows: int) -> None:
        self._screen.resize(rows, cols)

    def reset(self) -> None:
        self._screen.reset()

    def feed(self, data: bytes) -> None:
        if not data:
            return
        text = data.decode("cp437", errors="replace")
        self._stream.feed(text)

    def render_lines(self, width: int, height: int) -> list[str]:
        return render_cell_rows(self._screen.buffer, width, height)


# ---------------------------------------------------------------------------
# SGR helpers
# ---------------------------------------------------------------------------


_HEX_CHARS = frozenset("0123456789abcdef")


def _is_hex_color(value: str) -> bool:
    """Return True if *value* is a 6-character hex RGB string (e.g. ``"ff8000"``)."""
    return len(value) == 6 and all(c in _HEX_CHARS for c in value.lower())


def _hex_to_rgb(value: str) -> tuple[int, int, int]:
    """Parse a 6-char hex string into (R, G, B) integers."""
    return (int(value[0:2], 16), int(value[2:4], 16), int(value[4:6], 16))


def _color_sgr(color: str, *, is_fg: bool) -> list[int]:
    """Return SGR codes for a pyte color value.

    Handles three formats:
    - ``"default"`` -> no codes
    - Named 16-color (``"red"``, ``"brightcyan"``) -> single code from FG/BG tables
    - 6-char hex (``"ff8000"``) -> truecolor ``38;2;R;G;B`` or ``48;2;R;G;B``
    """
    if color == "default":
        return []
    table = FG_CODES if is_fg else BG_CODES
    if color in table:
        return [table[color]]
    if color.startswith("@") and len(color) <= 4 and color[1:].isdecimal() and int(color[1:]) < 256:
        return [38 if is_fg else 48, 5, int(color[1:])]
    if _is_hex_color(color):
        r, g, b = _hex_to_rgb(color)
        base = 38 if is_fg else 48
        return [base, 2, r, g, b]
    return []


def _attr_codes(bold: bool, underscore: bool, blink: bool, italics: bool = False) -> list[int]:
    codes: list[int] = []
    if bold:
        codes.append(1)
    if italics:
        codes.append(3)
    if underscore:
        codes.append(4)
    if blink:
        codes.append(5)
    return codes


def style_to_sgr(
    fg: str,
    bg: str,
    bold: bool,
    underscore: bool,
    reverse: bool,
    blink: bool,
    italics: bool = False,
    strikethrough: bool = False,
    dim: bool = False,
    concealed: bool = False,
) -> str:
    """Convert pyte cell style attributes to an SGR escape sequence.

    Supports named 16-color, 256-color (pyte hex), and truecolor (pyte hex).

    The sequence is absolute: it starts from a reset, so it sets exactly this
    style whatever the previous cell's was. Emitted relative to the previous
    style, a cell that dropped an attribute kept it -- bold, or a background,
    bleeding along the row from the cell before.

    The attributes go in the order the pen's do (1, 3, 4, 5, 7, 9), so a cell
    and the pen that drew it are written the same way.
    """
    codes = [0, *_attr_codes(bold, underscore, blink, italics)]
    # Reverse is sent as reverse. Swapping the colours instead looks the same
    # until both are the default, when the swap is no change at all -- which is
    # how a reversed cell on a default pen (vitetris's selected level) vanished.
    if reverse:
        codes.append(7)
    if dim:
        codes.insert(2 if bold else 1, 2)
    if concealed:
        codes.append(8)
    if strikethrough:
        codes.append(9)
    codes.extend(_color_sgr(fg, is_fg=True))
    codes.extend(_color_sgr(bg, is_fg=False))
    if codes == [0]:
        return ANSI_RESET
    return f"\x1b[{';'.join(str(c) for c in codes)}m"
