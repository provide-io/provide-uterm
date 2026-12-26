#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a shell showed so far, for whoever comes late.

The shell does not know how large anybody's terminal is, and at the edge there
is no emulator. So the output itself is kept, as far as it can still be seen:
written to an empty terminal it gives the screen that the others have.
"""

from __future__ import annotations

import re

from provide.uterm.shell._output import CLEAR_SCREEN

#: How many lines are kept: as many as the tallest terminal is expected to show.
KEPT_LINES = 100

#: The most that is kept, in characters. In a frame each takes six bytes at most
#: ("\u001b"), and the hub takes no message of more than 1 MiB.
KEPT_CHARS = 160 * 1024

_HOME = "\x1b[H"
_COLOR = re.compile(r"\x1b\[[0-9;]*m")
_POSITION = re.compile(r"\x1b\[[0-9;]*[Hf]")


class KeptScreen:
    """The output since the screen was last empty, without what nobody can see any more."""

    def __init__(self) -> None:
        self.text = ""
        #: Where the last output begins if it was a picture, and that without its colors.
        self._picture: tuple[int, str] | None = None

    def add(self, output: str) -> None:
        """Take what was just shown."""
        cleared = output.rfind(CLEAR_SCREEN)
        if cleared >= 0:
            self.text = ""
            output = output[cleared:]
        begins_at = len(self.text)
        shape = _COLOR.sub("", output) if output.startswith(_HOME) else ""
        if self._picture is not None and self._picture[1] == shape:
            # A moving picture: each frame covers the one before it.
            begins_at = self._picture[0]
        whole = self.text[:begins_at] + output
        self.text = _still_seen(whole)
        self._picture = (begins_at, shape) if shape and self.text == whole else None


def _still_seen(text: str) -> str:
    """*text* without the lines that scrolled away, and without the first of what is too much."""
    if len(text) > KEPT_CHARS:
        line = text.find("\n", len(text) - KEPT_CHARS - 1)
        text = text[line + 1 :] if line >= 0 else text[-KEPT_CHARS:]
    # Only from the last place that was gone to: what comes after it may lie over what was before.
    start = 0
    for position in _POSITION.finditer(text):
        start = position.end()
    lines = text[start:].split("\n")
    return text if len(lines) - 1 <= KEPT_LINES else "\n".join(lines[-KEPT_LINES - 1 :])
