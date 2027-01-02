#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker-owned terminal protocol. A viewer never receives the child's queries."""

from __future__ import annotations

import re

from pyte.screens import Char

from provide.uterm._vt_limits import BoundedStream
from provide.uterm.emulator import TerminalEmulator, _TolerantScreen

_ESC = "\x1b"
_CSI = _ESC + "["


# Char._replace preserves its subclass on writes, combining marks and copies.
# Keep the native tuple shape so pyte can still move cells and reset the pen.
class _Faint(Char):
    __slots__ = ()
    dim = True


class _Concealed(Char):
    __slots__ = ()
    concealed = True


class _FaintConcealed(_Faint):
    __slots__ = ()
    concealed = True


_CELL_TYPES: dict[tuple[bool, bool], type[Char]] = {
    (False, False): Char,
    (True, False): _Faint,
    (False, True): _Concealed,
    (True, True): _FaintConcealed,
}


def _sgr(args: str) -> str | None:
    parts = iter(args.split(";"))
    out = []
    for group in parts:
        match group.split(":"):
            case ["4", "0"]:
                out.append("24")
            case ["4", "1" | "2" | "3" | "4" | "5"]:
                out.append("4")
            case ["38" | "48" as op, "5", index]:
                out.extend([op, "5", index])
            case ["38" | "48" as op, "2", r, g, b] | ["38" | "48" as op, "2", "", r, g, b]:
                out.extend([op, "2", r, g, b])
            case ["38" | "48" as op]:
                kind = next(parts, "")
                n = {"5": 1, "2": 3}.get(kind)
                if not n:
                    return None
                out.extend([op, kind])
                for _ in range(n):
                    value = next(parts, None)
                    if value is None:
                        return None
                    out.append(value)
            case ["58"]:
                n = {"5": 1, "2": 3}.get(next(parts, ""))
                if not n:
                    return None
                for _ in range(n):
                    next(parts, None)
            case [value] if value != "59":
                out.append(value)
    return ";".join(out) if out else None


class _IndexedScreen(_TolerantScreen):
    """Extend pyte's cell only for worker output."""

    def select_graphic_rendition(self, *attrs: int) -> None:
        parts = iter(attrs or (0,))
        for code in parts:
            if code in (38, 48):
                kind = next(parts, None)
                if kind == 5:
                    index = next(parts, -1)
                    if 0 <= index <= 255:
                        cell = self.cursor.attrs
                        self.cursor.attrs = (
                            cell._replace(fg=f"@{index}") if code == 38 else cell._replace(bg=f"@{index}")
                        )
                elif kind == 2:
                    rgb = [next(parts, -1) for _ in range(3)]
                    if all(0 <= c <= 255 for c in rgb):
                        super().select_graphic_rendition(code, kind, *rgb)
            elif code in (2, 8, 22, 28):
                cell = self.cursor.attrs
                dim = code == 2 if code in (2, 22) else isinstance(cell, _Faint)
                concealed = code == 8 if code in (8, 28) else isinstance(cell, (_Concealed, _FaintConcealed))
                if code == 22:
                    cell = cell._replace(bold=False)
                self.cursor.attrs = _CELL_TYPES[dim, concealed](*cell)
            else:
                super().select_graphic_rendition(code)


class WorkerTerminal(TerminalEmulator):
    """Parse on both views, but deliver only the local view's replies."""

    def __init__(self, cols: int, rows: int, *, foreground: str | None = None, background: str | None = None) -> None:
        super().__init__(cols, rows, receive_encoding="utf-8")
        self._colors = {}
        for op, color in (("10", foreground), ("11", background)):
            if color is None:
                continue
            if not isinstance(color, str) or not re.fullmatch(r"#[a-fA-F0-9]{6}", color):
                raise ValueError("expected #RRGGBB")
            rgb = "/".join(color[i : i + 2].lower() * 2 for i in (1, 3, 5))
            self._colors[f"{op};?"] = f"{_ESC}]{op};rgb:{rgb}{_ESC}\\"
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
        if op == "u" and args == "?":
            replies.append(f"{_CSI}?{self._keys}u")
        elif op == "p" and re.fullmatch(r"\?[0-9]{1,5}\$", args):
            mode = int(args[1:-1])
            status = 0
            if mode in (1, 5, 6, 7, 25, 47, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1047, 1049, 2004):
                enabled = self._focus if mode == 1004 else (mode << 5) in self._screen.mode
                status = 1 if enabled else 2
            replies.append(f"{_CSI}?{mode};{status}$y")
        elif op == "m" and all(ch in "0123456789:;" for ch in args):
            normalized = _sgr(args)
            if normalized is not None:
                super().process((_CSI + normalized + "m").encode())
                return _CSI + args + "m"
        elif op == "c" and args in ("", "0"):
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
            if self._state == "osc_escape":
                self._state = "escape"
                if ch == "\\":
                    replies.append(self._colors.get(self._params, ""))
                self._params = ""
            if self._state == "]" and ch == _ESC:
                self._state = "osc_escape"
            elif ch in "\x18\x1a\x1b":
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
                replies.append(self._colors.get(self._params, ""))
                self._state = self._params = ""
            elif self._state == "]" and len(self._params) < 5:
                self._params += ch
        flush()
        return "".join(output).encode(), "".join(replies).encode()
