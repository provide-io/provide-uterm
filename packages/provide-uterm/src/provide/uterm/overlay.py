#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""One local key over a live terminal, using the emulator extra's width table."""

from __future__ import annotations

from codecs import utf_8_decode
from dataclasses import dataclass
from typing import Literal

from wcwidth import wcwidth

_PASTE_END = b"\x1b[201~"


@dataclass(frozen=True, slots=True)
class OverlayEvent:
    """Local result. The embedding application decides what the key means."""

    kind: Literal["pending", "key", "cancelled"]
    key: str | None = None


def _validate(prompt: str, cols: int) -> None:
    if not isinstance(cols, int) or not 2 <= cols <= 2048:
        raise ValueError("expected 2 to 2048 columns")
    if not isinstance(prompt, str) or len(prompt) >= cols or not prompt.strip(" "):
        raise ValueError("expected a visible single-line prompt shorter than the terminal width")
    for char in prompt:
        width = wcwidth(char)
        if width <= 0 or width >= cols or "\ud800" <= char <= "\udfff":
            raise ValueError("prompt contains an unsafe character or does not fit")
        cols -= width


class LocalOverlay:
    """One prompt per local attachment. Never forward its input to the program."""

    def __init__(self, prompt: str, cols: int) -> None:
        """Validate the prompt and reserve the final column to avoid line wrap."""
        _validate(prompt, cols)
        self._prompt = prompt
        self._mode = "text"
        self._buf = bytearray()
        self._escaped = False
        self._count = 0

    def draw(self) -> str:
        """Draw only on the local client. Continue updating the program's emulator."""
        if self._mode == "done":
            return ""
        return f"\x1b7\x1b[H\x1b[0m\x1b[2K\x1b[7m{self._prompt}\x1b[0m\x1b8"

    def cancel(self) -> OverlayEvent:
        """Stop waiting for a key, including on timeout or disconnect."""
        self._buf.clear()
        self._mode = "done"
        return OverlayEvent("cancelled")

    def restore(self, screen: str) -> str:
        """Return the current trusted repaint once. Call on every exit path."""
        self.cancel()
        if not self._prompt:
            return ""
        self._prompt = ""
        return screen

    def feed(self, data: bytes) -> OverlayEvent:
        """Consume the full read, swallowing split escape sequences and bracketed paste."""
        if self._mode == "done":
            return OverlayEvent("cancelled")
        for byte in data:
            result = self._push(byte)
            if result is not None:
                self._mode = "done"
                self._buf.clear()
                return result
        return OverlayEvent("pending")

    def _push(self, byte: int) -> OverlayEvent | None:
        if self._mode == "text":
            if not self._buf and byte == 27:
                self._mode = "escape"
                return None
            # CPython otherwise waits for a third byte even after a surrogate prefix.
            if self._buf == b"\xed" and byte >= 0xA0:
                return self.cancel()
            self._buf.append(byte)
            try:
                char, _ = utf_8_decode(bytes(self._buf), "strict", False)
            except UnicodeDecodeError:
                return self.cancel()
            if char:
                return OverlayEvent("key", char) if wcwidth(char) > 0 else self.cancel()
        elif self._mode == "escape":
            if byte in b"[O":
                self._mode = "sequence"
                self._buf.append(byte)
            elif byte in b"]PX^_":
                self._mode = "string"
            else:
                return self.cancel()
        elif self._mode == "sequence":
            return self._sequence(byte)
        elif self._mode == "string":
            if byte == 7 or (self._escaped and byte == 92):
                return self.cancel()
            self._escaped = byte == 27
        elif self._mode == "mouse":
            self._count -= 1
            if not self._count:
                return self.cancel()
        else:
            self._count = self._count + 1 if _PASTE_END[self._count] == byte else int(byte == 27)
            if self._count == len(_PASTE_END):
                return self.cancel()
        return None

    def _sequence(self, byte: int) -> OverlayEvent | None:
        if 0x40 <= byte <= 0x7E:
            if self._buf == b"[200" and byte == ord("~"):
                self._mode = "paste"
            elif self._buf == b"[" and byte == ord("M"):
                self._mode = "mouse"
                self._count = 3
            else:
                return self.cancel()
        elif len(self._buf) < 5:
            self._buf.append(byte)
        return None
