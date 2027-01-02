#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker-owned terminal protocol. A viewer never receives the child's queries."""

from __future__ import annotations

from provide.uterm.emulator import BoundedStream, TerminalEmulator, _TolerantScreen

_ESC = "\x1b"
_CSI = _ESC + "["


class _IndexedScreen(_TolerantScreen):
    """Keep the palette address separate from a literal RGB triple."""

    def select_graphic_rendition(self, *attrs: int) -> None:
        start = i = 0
        while i + 1 < len(attrs):
            if attrs[i] not in (38, 48):
                i += 1
                continue
            if attrs[i + 1] == 2:
                i += 5
                continue
            if attrs[i + 1] != 5 or i + 2 >= len(attrs):
                i += 2
                continue
            if start < i:
                super().select_graphic_rendition(*attrs[start:i])
            if 0 <= attrs[i + 2] <= 255:
                key = "fg" if attrs[i] == 38 else "bg"
                self.cursor.attrs = self.cursor.attrs._replace(**{key: f"@{attrs[i + 2]}"})
            start = i = i + 3
        if start < len(attrs) or not attrs:
            super().select_graphic_rendition(*attrs[start:])


class WorkerTerminal(TerminalEmulator):
    """Parse on both views, but deliver only the local view's replies."""

    def __init__(self, cols: int, rows: int) -> None:
        super().__init__(cols, rows, receive_encoding="utf-8")
        self._primary: tuple[_TolerantScreen, BoundedStream] | None = None
        self._new_screen()
        self._state = ""
        self._params = ""
        self._keys = self._modify = 0
        self._stack: list[int] = []
        self._focus = False

    def _new_screen(self) -> None:
        self._screen = _IndexedScreen(self.cols, self.rows)
        self._stream = BoundedStream(self._screen)
        self._stream.use_utf8 = False

    def resize(self, cols: int, rows: int) -> None:
        super().resize(cols, rows)
        if self._primary:
            self._primary[0].resize(rows, cols)

    def ansi_screen(self) -> str:
        focus = "h" if self._focus else "l"
        return super().ansi_screen() + f"{_CSI}?1004{focus}{_CSI}={self._keys}u{_CSI}>4;{self._modify}m"

    def _keyboard(self, args: str) -> str:
        value, _, how = args[1:].partition(";")
        if value and not value.isdecimal():
            return ""
        number = int(value or 0)
        if args[0] == "<":
            for _ in range(min(17, number or 1)):
                self._keys = self._stack.pop() if self._stack else 0
        elif how in ("", "1", "2", "3"):
            if args[0] == ">":
                self._stack = [*self._stack[-15:], self._keys]
            bits = number & 31
            self._keys = {"2": self._keys | bits, "3": self._keys & ~bits}.get(how, bits)
        return f"{_CSI}={self._keys}u"

    def _mode(self, args: str, enabled: bool) -> None:
        for mode in args.split(";"):
            if mode == "1004":
                self._focus = enabled
            if mode in ("47", "1047", "1049"):
                if enabled and self._primary is None:
                    self._primary = self._screen, self._stream
                    self._new_screen()
                elif not enabled and self._primary:
                    self._screen, self._stream = self._primary
                    self._primary = None

    def _csi(self, args: str, op: str, replies: list[str]) -> str:
        if op == "c" and args in ("", "0"):
            replies.append(_CSI + "?1;0c")
        elif op == "n" and args == "5":
            replies.append(_CSI + "0n")
        elif op == "n" and args in ("6", "?6"):
            prefix = "?" if args == "?6" else ""
            screen = self._screen
            top = screen.margins.top if screen.margins and (6 << 5) in screen.mode else 0
            replies.append(f"{_CSI}{prefix}{screen.cursor.y + 1 - top};{min(screen.columns, screen.cursor.x + 1)}R")
        elif op == "u" and args.startswith(("<", ">", "=")):
            return self._keyboard(args)
        elif op == "m" and args in (">4", ">4;0", ">4;1", ">4;2"):
            self._modify = int(args[3:] or 0)
            return f"{_CSI}>4;{self._modify}m"
        elif all(ch in "0123456789;" for ch in args.removeprefix("?")):
            if args.startswith("?"):
                if op not in "hl":
                    return ""
                self._mode(args[1:], op == "h")
            elif op not in "@ABCDEFGHIJKLMPSTXZ`adefghlmrsu":
                return ""
            command = _CSI + args + op
            super().process(command.encode())
            return command
        return ""

    def consume(self, text: str) -> tuple[bytes, bytes]:
        """Keep at most one bounded control header across reads. Discard string bodies."""
        output: list[str] = []
        replies: list[str] = []
        plain: list[str] = []

        def flush() -> None:
            if plain:
                chunk = "".join(plain)
                super(WorkerTerminal, self).process(chunk.encode())
                output.append(chunk)
                plain.clear()

        for ch in text:
            if ch in "\x18\x1a\x1b":
                flush()
                self._state = "escape" if ch == _ESC else ""
                self._params = ""
            elif not self._state:
                plain.append(ch)
            elif self._state == "escape":
                if ch == "[":
                    self._state = "csi"
                elif ch in "_P^X]":
                    self._state = ch
                else:
                    self._state = ""
                    if ch == "c":
                        self._primary = None
                        self._keys = self._modify = 0
                        self._stack.clear()
                        self._focus = False
                    if ch not in "\\Z":
                        plain.extend((_ESC, ch))
            elif self._state in ("csi", "discard"):
                if "@" <= ch <= "~":
                    if self._state == "csi":
                        output.append(self._csi(self._params, ch, replies))
                    self._state = self._params = ""
                elif " " <= ch <= "?" and len(self._params) < 256:
                    self._params += ch
                else:
                    self._state = "discard"
            elif self._state == "]" and ch == "\x07":
                self._state = ""
        flush()
        return "".join(output).encode(), "".join(replies).encode()
