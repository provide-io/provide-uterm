#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Caps on the terminal state that output can grow, applied around pyte.

pyte keeps everything a stream sends it: a cursor for every DECSC, the text of
an OSC string nobody terminated, every parameter of a control sequence, and
every combining mark on a cell (normalizing the whole pile again for each one).
Terminal output is whatever the session runs, so each of those is memory, or
quadratic time, that a remote program can take. Real programs stay far below
every cap here, so output within them renders exactly as before. The Go and
Rust ports use the same numbers.

pyte's parser is a generator whose state cannot be reached, so
:class:`BoundedStream` follows it one character at a time and withholds the
characters that would grow it past a cap. :class:`BoundedScreen` caps the state
the screen holds.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

import pyte
from provide.uterm._unicode import combining
from pyte import control as _ctrl
from pyte import modes as _modes
from wcwidth import wcwidth

if TYPE_CHECKING:
    from collections.abc import Callable

#: The most cursors DECSC keeps; the oldest is dropped.
MAX_SAVEPOINTS = 1024
#: The most OSC text collected, in UTF-8 bytes; the rest is discarded up to the
#: terminator.
MAX_OSC_BYTES = 64 * 1024
#: The most parameters one control sequence keeps; the rest are discarded.
MAX_CSI_PARAMS = 4096
#: The most combining-mark text on one cell, in UTF-8 bytes. A mark that would
#: take the cell past it is discarded.
MAX_COMBINING_BYTES = 256

#: pyte clamps a parameter to this, so digits past it change nothing.
_CSI_PARAM_CEILING = 9999
#: Characters that leave pyte inside a control sequence: the private marker,
#: the two it skips, and the C0 controls it executes on the way.
_CSI_CONTINUES = frozenset(("?", _ctrl.SP, ">", _ctrl.BEL, _ctrl.BS, _ctrl.HT, _ctrl.LF, _ctrl.VT, _ctrl.FF, _ctrl.CR))


def _utf8_len(text: str) -> int:
    return len(text.encode("utf-8", "surrogatepass"))


class BoundedStream(pyte.Stream):
    """A :class:`pyte.Stream` whose OSC text and CSI parameters are capped."""

    _state: Callable[[str], bool | None]
    _csi_value: int
    _csi_separators: int
    _osc_bytes: int

    def _initialize_parser(self) -> None:
        # pyte calls this to start, and again after a handler raised: both put
        # its parser at ground.
        super()._initialize_parser()
        self._state = self._ground

    def _send_to_parser(self, data: str) -> bool | None:
        return self._state(data)

    def _forward(self, char: str) -> bool | None:
        return super()._send_to_parser(char)

    def _ground(self, char: str) -> bool | None:
        if char == _ctrl.ESC:
            self._state = self._escape
        elif char == _ctrl.CSI_C1:
            self._enter_csi()
        elif char == _ctrl.OSC_C1:
            self._state = self._osc_code
        return self._forward(char)

    def _escape(self, char: str) -> bool | None:
        if char == "[":
            self._enter_csi()
        elif char == "]":
            self._state = self._osc_code
        elif char in "#%()":
            self._state = self._final
        else:
            self._state = self._ground
        return self._forward(char)

    def _final(self, char: str) -> bool | None:
        """The last character of a sequence, whatever it is."""
        self._state = self._ground
        return self._forward(char)

    def _enter_csi(self) -> None:
        self._state = self._csi
        self._csi_value = 0
        self._csi_separators = 0

    def _csi(self, char: str) -> bool | None:
        if char.isdigit():
            return self._csi_digit(char)
        if char == ";":
            # The final character closes the last parameter, so the separator
            # that would open one too many is withheld, with all after it.
            if self._csi_separators < MAX_CSI_PARAMS:
                self._csi_separators += 1
            if self._csi_separators == MAX_CSI_PARAMS:
                return None
            self._csi_value = 0
        elif char == "$":
            self._state = self._final
        elif char not in _CSI_CONTINUES:
            self._state = self._ground
        return self._forward(char)

    def _csi_digit(self, char: str) -> bool | None:
        """One digit of a parameter, withheld when it cannot change the value.

        pyte collects the digits as text and hands them to ``int``, which raises
        past 4300 of them, and collects anything ``str.isdigit`` accepts, which
        includes digits ``int`` refuses: ``ESC [ ² m`` (four bytes of CP437)
        raised out of the read loop. Only ASCII digits are parameters; any other
        ends the sequence unrecognised, as in the ports.
        """
        if not char.isascii():
            self._state = self._ground
            return self._forward(_ctrl.NUL)
        if self._csi_separators == MAX_CSI_PARAMS or self._csi_value > _CSI_PARAM_CEILING:
            return None
        self._csi_value = self._csi_value * 10 + int(char)
        return self._forward(char) if self._csi_value else None

    def _osc_code(self, char: str) -> bool | None:
        # R and P (reset and set palette) are whole sequences to pyte.
        self._state = self._ground if char in "RP" else self._osc
        self._osc_bytes = 0
        return self._forward(char)

    def _osc(self, char: str) -> bool | None:
        if char == _ctrl.ESC:
            # Held until the next character says whether it is a terminator,
            # because pyte always collects one that is not.
            self._state = self._osc_escape
            return None
        if char in (_ctrl.BEL, _ctrl.ST_C1):
            return self._final(char)
        return self._collect_osc(char)

    def _osc_escape(self, char: str) -> bool | None:
        if char == "\\":
            self._forward(_ctrl.ESC)
            return self._final(char)
        self._state = self._osc
        return self._collect_osc(_ctrl.ESC + char)

    def _collect_osc(self, text: str) -> bool | None:
        size = _utf8_len(text)
        if self._osc_bytes + size <= MAX_OSC_BYTES:
            self._osc_bytes += size
            for char in text:
                self._forward(char)
        return None  # inside the string whether or not the text was kept


def _combines(char: str) -> bool:
    """Whether pyte adds *char* to the cell before it, by pyte's own test."""
    return wcwidth(char) == 0 and combining(char) != 0


class BoundedScreen(pyte.Screen):
    """A :class:`pyte.Screen` whose saved cursors and cell contents are capped."""

    def save_cursor(self) -> None:
        super().save_cursor()
        del self.savepoints[:-MAX_SAVEPOINTS]

    def draw(self, data: str) -> None:
        """Draw *data*, discarding combining marks a full cell has no room for."""
        if data.isascii() or not any(map(_combines, data)):
            super().draw(data)
            return
        start = 0
        shown = data.translate(self.g1_charset if self.charset else self.g0_charset)
        for index, char in enumerate(shown):
            if _combines(char):
                super().draw(data[start:index])
                self._draw_mark(data[index])
                start = index + 1
            elif wcwidth(char) <= 0:
                # pyte drops the rest of a run at a character it cannot draw.
                super().draw(data[start : index + 1])
                return
        super().draw(data[start:])

    def _draw_mark(self, mark: str) -> None:
        if self.cursor.x == self.columns and _modes.DECAWM in self.mode:
            # pyte wraps before it combines. Doing it here first says which
            # cell the mark lands on.
            self.dirty.add(self.cursor.y)
            self.carriage_return()
            self.linefeed()
        x, y = self.cursor.x, self.cursor.y
        if x == 0:
            # At the start of a line the mark lands on the end of the one above.
            x, y = self.columns, y - 1
        # pyte ignores a mark at the home position, so there is no cell to fill.
        if y < 0 or _utf8_len(self.buffer[y][x - 1].data[1:]) + _utf8_len(mark) <= MAX_COMBINING_BYTES:
            super().draw(mark)
