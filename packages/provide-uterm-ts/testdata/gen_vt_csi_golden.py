#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Record how the reference parses the inside of a CSI sequence.

A control character, a marker or an intermediate can appear between the
introducer and the final byte, and each is executed, skipped, drawn or taken
for the final byte. Each input here is every short combination of those, with
text on both sides, fed to the emulator's own screen.

Kept apart from ``vt_golden.json``, whose copies in the other ports must stay
byte-identical.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_vt_csi_golden.py
"""

from __future__ import annotations

import itertools
import json
from pathlib import Path
from typing import Any

import pyte

from provide.uterm.emulator import _TolerantScreen

OUT = Path(__file__).with_name("vt_csi_golden.json")

COLS = 12
ROWS = 4

#: One of each kind of character a sequence can contain. ESC is not special
#: inside one: it is a final byte with no handler.
SYMBOLS = "\x07\x08\x09\x0a\x0b\x0c\x0d\x00\x0e\x18\x1a\x1b\x7f ><=?!\"$'4;mKA"

#: Longer shapes, including the ones real programs send.
SEQUENCES = [
    "1\r2m",
    "4 q",
    ">4;2m",
    ">4;m",
    "4>9m",
    ">c",
    "=c",
    "<u",
    "!p",
    "?25$p",
    '61"p',
    "?4m",
    "4?m",
    "?2A",
    "?2J",
    "?1K",
    "2?J",
    "?25l",
    "2?5l",
    "2\n;\n2H",
    "1;4\x18m",
    "4$$m",
    "4$",
    "3\x1b[4m",
    "99999\t9C",
    " ;  4m",
    *(f"1;2H\x1b[{how}{final}" for how in (0, 1, 2, 3, 4, 9999) for final in "JK"),
]

#: Whole inputs: escapes that take one more character than ``ESC x`` does.
ESCAPES = [
    "\x1b%GX",
    "\x1b%@X",
    "\x1b%",
    "\x1b#8",
    "\x1b#8X",
    "\x1b[4mu\x1b[m\x1b#8",
    "\x1b#3X",
    "\x1b#",
    "\x1b%\x1b[4m",
]


def _state(chunks: list[str]) -> list[Any]:
    """Display, cursor and underlined cells after ``chunks``."""
    screen = _TolerantScreen(COLS, ROWS)
    stream = pyte.Stream(screen)
    for chunk in chunks:
        stream.feed(chunk)
    underlined = [[y, x] for y in range(ROWS) for x in range(COLS) if screen.buffer[y][x].underscore]
    cursor = screen.cursor
    return ["|".join(row.rstrip() for row in screen.display), cursor.x, cursor.y, cursor.hidden, underlined]


def _inputs() -> list[str]:
    """What goes between the introducer and the text after it."""
    bodies = ["".join(body) for length in (1, 2) for body in itertools.product(SYMBOLS, repeat=length)]
    # A final byte after each, for the bodies that did not end the sequence.
    return list(dict.fromkeys([*bodies, *(body + "m" for body in bodies), *SEQUENCES]))


def main() -> int:
    """Write the corpus and report its size."""
    records = [[body, _state(["ab\ncd", f"\x1b[{body}", "XYZ"])] for body in _inputs()]
    escapes = [[text, _state(["ab\ncd", text, "XYZ"])] for text in ESCAPES]
    payload = {"cols": COLS, "rows": ROWS, "escapes": escapes, "records": records}
    lines = ",\n".join(json.dumps(record) for record in records)
    head = json.dumps({"cols": COLS, "rows": ROWS, "escapes": escapes})[:-1]
    text = f'{head}, "records": [\n{lines}\n]}}\n'
    if json.loads(text) != payload:
        raise RuntimeError("the corpus does not read back as recorded")
    OUT.write_text(text, encoding="utf-8")
    print(f"wrote {OUT} ({len(records)} records)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
