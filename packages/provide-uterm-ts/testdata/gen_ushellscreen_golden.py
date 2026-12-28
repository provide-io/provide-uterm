#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a late viewer of `ushell` sees.

Whoever comes late sees the screen that the others have. The shell keeps its
output for that, as far as it can still be seen.

`kept` is about that alone. Each of a row's `steps` is some output and all that
is kept after it:

* What clears the screen (`clear`) is the first of what is kept.
* A picture begins at the top left (`home`). One that is the last output but for
  its colors takes the place of that, as the frames of a moving picture do.
* No more than `lines` lines are kept, counted from the last place in the output
  that the cursor was sent to: what comes before that may still be seen.
* No more than `chars` characters (code points) are kept, from the beginning of a
  line if there is one. A row that is about this has `made` in the place of
  `steps`: pieces, each a text and how often it is repeated, and the length and
  the SHA-256 (of the UTF-8) of what is kept.

`sessions` are sessions at the shell. The welcome was polled before the first
step. After each one `screen` is that of the snapshot:

* `type`: keys, all at once, and the commands in them have come to their end.
* `clear`: the session is cleared from outside.

`before` is the snapshot's `screen` and `cursor` before the welcome was polled.
Output that nobody has polled yet is in no snapshot: it is still to come for
everybody.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_ushellscreen_golden.py
"""

from __future__ import annotations

import asyncio
import hashlib
import json
from pathlib import Path
from typing import Any

from provide.uterm.shell._output import CLEAR_SCREEN
from provide.uterm.shell.terminal import UshellConnector
from provide.uterm.shell.terminal._kept_screen import _HOME, KEPT_CHARS, KEPT_LINES, KeptScreen

OUT = Path(__file__).with_name("ushellscreen_golden.json")
RED, BLUE, PLAIN = "\x1b[31m", "\x1b[48;2;0;0;255m", "\x1b[0m"


def _picture(color: str, columns: int = 3, rows: int = 2) -> str:
    return _HOME + f"{color}{'▄' * columns}{PLAIN}\r\n" * rows


KEPT: list[tuple[str, list[str]]] = [
    ("nothing", [""]),
    ("one after another", ["a", "", "b\r\n", "c"]),
    ("cleared", ["a\r\n", CLEAR_SCREEN, "b"]),
    ("cleared in between", ["a\r\n", f"b{CLEAR_SCREEN}c"]),
    ("cleared twice", [f"a{CLEAR_SCREEN}b{CLEAR_SCREEN}c"]),
    ("home does not clear", ["a\r\n", f"b{_HOME}c"]),
    ("half cleared", ["a", "\x1b[2J", "b"]),
    ("a moving picture", ["text\r\n", _picture(RED), _picture(BLUE), _picture(RED), "$ "]),
    ("the next frame has no color", [_HOME + RED + "x" + PLAIN, _HOME + "x"]),
    ("a moving picture after a clear", [CLEAR_SCREEN, _picture(RED), _picture(BLUE)]),
    ("typed over a moving picture", [_picture(RED), "x", _picture(BLUE), _picture(RED)]),
    ("pictures of two sizes", [_picture(RED), _picture(BLUE, columns=2), _picture(BLUE, rows=1)]),
    ("two pictures, each with a prompt", [_picture(RED) + "$ ", _picture(BLUE) + "$ ", _picture(BLUE, 2) + "$ "]),
    ("the same text twice", ["same\r\n", "same\r\n"]),
    ("a picture that clears", [CLEAR_SCREEN + "x", CLEAR_SCREEN + "x"]),
    ("a picture, cleared, and again", [_picture(RED), CLEAR_SCREEN + _picture(BLUE), _picture(RED)]),
    ("as many lines as are kept", ["\n" * KEPT_LINES + "a"]),
    ("a line more", ["1\n" + "2\n" * KEPT_LINES + "a", "\r\n"]),
    ("lines under a picture", ["a\r\n", _HOME, "b\r\n" * KEPT_LINES, "c", "\r\n"]),
    ("lines after the cursor was sent", ["a\n" * 9 + "\x1b[5;7H" + "b\n" * KEPT_LINES, "\x1b[3;1f", "c\n", "\x1b[f"]),
    ("a color is no place", ["1\n" + "2\n" * KEPT_LINES + "\x1b[1;31m"]),
    ("a picture taller than is kept", [_picture(RED, 1, KEPT_LINES + 1), _picture(BLUE, 1, KEPT_LINES + 1)]),
]
MADE: list[tuple[str, list[tuple[str, int]]]] = [
    ("as much as is kept", [("a", KEPT_CHARS)]),
    ("a character more", [("a", KEPT_CHARS), ("b", 1)]),
    ("the cut follows the first newline", [("\n", 1), ("a", KEPT_CHARS)]),
    ("from the beginning of a line", [("a\n", 2), ("b", KEPT_CHARS - 1)]),
    ("a line that just fits", [("a\n", 2), ("b", KEPT_CHARS)]),
    ("a line that just does not", [("a\n", 2), ("b", KEPT_CHARS + 1)]),
    ("the first line there is", [("a", 9), ("\n", 1), ("b", 9), ("\n", 1), ("c", KEPT_CHARS - 15)]),
    ("the last BMP code point scrolls away", [("\uffff", 1), ("z", KEPT_CHARS)]),
    ("a short screen with long characters", [("\N{GRINNING FACE}", KEPT_CHARS // 2 + 1)]),
    ("characters outside the first plane", [("a", 1), ("\N{GRINNING FACE}", KEPT_CHARS)]),
    ("the frames of a picture that is too large", [(_HOME + "x" * (KEPT_CHARS // 2) + "\r\n", 1)] * 3),
    (
        "a cropped screen loses the frame offset",
        [("a", KEPT_CHARS - 5), (_HOME + RED + "x" + PLAIN, 1), (_HOME + "x", 1)],
    ),
    ("a picture over a full screen", [("a", KEPT_CHARS), (_picture(RED), 1), (_picture(BLUE), 1)]),
]
SESSIONS: list[tuple[str, list[dict[str, Any]]]] = [
    ("the output of commands", [{"type": "help clear\r"}, {"type": "nothing\r"}, {"type": "help clear\r"}]),
    ("a line half typed", [{"type": "hep"}, {"type": "\x7f"}, {"type": "lp clear"}, {"type": "\r"}]),
    ("ended with ctrl+c", [{"type": "half"}, {"type": "\x03"}, {"type": "x"}]),
    ("two lines at once", [{"type": "help clear\rhelp clear\rx"}]),
    ("cleared by command", [{"type": "help\r"}, {"type": "clear\r"}, {"type": "help clear\r"}]),
    ("cleared between commands", [{"type": "help\rclear\rhelp clear\r"}]),
    ("cleared from outside", [{"type": "help\rhalf"}, {"clear": True}, {"type": "clear\r"}, {"type": "x"}]),
]


def _kept_row(name: str, outputs: list[str]) -> dict[str, Any]:
    kept = KeptScreen()
    steps = []
    for output in outputs:
        kept.add(output)
        steps.append([output, kept.text])
    return {"name": name, "steps": steps}


def _made_row(name: str, pieces: list[tuple[str, int]]) -> dict[str, Any]:
    kept = KeptScreen()
    for text, times in pieces:
        kept.add(text * times)
    return {
        "name": name,
        "made": [list(piece) for piece in pieces],
        "length": len(kept.text),
        "sha256": hashlib.sha256(kept.text.encode()).hexdigest(),
    }


async def _session_row(name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    shell = UshellConnector("s1")
    await shell.start()
    await shell.poll_messages()
    done = []
    for step in steps:
        await (shell.clear() if "clear" in step else shell.handle_input(step["type"]))
        done.append({**step, "screen": (await shell.get_snapshot())["screen"]})
    return {"name": name, "steps": done}


async def _mode(configured: str, set_before: str | None) -> dict[str, Any]:
    shell = UshellConnector("s1", config={"input_mode": configured})
    await shell.start()
    if set_before is not None:
        await shell.set_mode(set_before)
    hello, _ = await shell.poll_messages()
    return {"configured": configured, "set_before": set_before, "welcome": hello["input_mode"]}


async def _build() -> dict[str, Any]:
    before = await UshellConnector("s1").get_snapshot()
    return {
        "modes": [
            await _mode("open", None),
            await _mode("hijack", None),
            await _mode("open", "hijack"),
            await _mode("hijack", "open"),
        ],
        "lines": KEPT_LINES,
        "chars": KEPT_CHARS,
        "clear": CLEAR_SCREEN,
        "home": _HOME,
        "before": {"screen": before["screen"], "cursor": before["cursor"]},
        "kept": [_kept_row(*row) for row in KEPT] + [_made_row(*row) for row in MADE],
        "sessions": [await _session_row(*row) for row in SESSIONS],
    }


def main() -> None:
    corpus = asyncio.run(_build())
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['kept'])} + {len(corpus['sessions'])} rows)")


if __name__ == "__main__":
    main()
