#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How deep the lists and objects of a JSON text may stand in each other.

Checked in the text, before it is parsed: how deep a parser can go depends on
the parser, on the platform and on how much of the stack is in use already.
"""

from __future__ import annotations

import base64
import binascii
import json
import re
from itertools import accumulate
from typing import Any

# How deep a control frame may nest, and any other JSON from outside. The deepest
# field that a control frame of ours has is two levels down.
MAX_FRAME_NESTING = 32
MAX_NESTING = 64

# A string, or as much of one as there is; the group is its end.
_STRING = re.compile(r'"(?:[^"\\]++|\\.)*+("?)', re.DOTALL)
_IN_STRING = re.compile(r'(?:[^"\\]++|\\.)*+', re.DOTALL)
# An opening bracket is one more, a closing one is one less (-1 as a byte).
_BRACKETS = bytes.maketrans(b"[{]}", b"\x01\x01\xff\xff")
_NO_BRACKETS = bytes(set(range(256)) - set(b"[]{}"))


class NestingCount:
    """Counts the open brackets of a JSON text that comes in pieces.

    Brackets in a string do not count. The text need not be valid: whatever it
    is, a parser opens no more than this before it finds the fault. Nothing here
    goes through the text in Python, so that a long one does not hold up others.
    """

    def __init__(self, levels: int) -> None:
        self._levels = levels
        self._open = 0
        self._in_string = False
        # The piece before ended with a backslash in a string.
        self._escape = False

    def exceeded_by(self, text: str) -> bool:
        """Whether the text goes deeper than that in this next piece of it."""
        if not text:
            return False
        if self._in_string:
            # Begins again where the string ends.
            rest = text[1:] if self._escape else text
            inside = _IN_STRING.match(rest)
            text = '"' + rest[inside.end() if inside else 0 :]
        marks, strings = _STRING.subn(r"\1", text)
        # The last one may go on.
        self._in_string = strings > marks.count('"')
        backslashes = len(text) - len(text.rstrip("\\"))
        self._escape = self._in_string and backslashes % 2 == 1
        brackets = marks.encode("utf-8", "surrogatepass").translate(_BRACKETS, _NO_BRACKETS)
        open_so_far = list(accumulate(memoryview(brackets).cast("b"), initial=self._open))
        self._open = open_so_far[-1]
        return max(open_so_far) > self._levels


def nests_deeper(text: str, levels: int) -> bool:
    """Whether the lists and objects of a JSON *text* nest more than *levels* deep."""
    # Hardly any text has that many of them at all.
    if text.count("[") + text.count("{") <= levels:
        return False
    return NestingCount(levels).exceeded_by(text)


def _as_text(data: bytes | bytearray) -> str:
    """Bytes as ``json.loads`` reads them."""
    return data.decode(json.detect_encoding(data), "surrogatepass")


def _checked(text: str, levels: int) -> str:
    if nests_deeper(text, levels):
        raise json.JSONDecodeError(f"nests deeper than {levels} levels", text, 0)
    return text


def loads(data: str | bytes | bytearray, levels: int = MAX_NESTING, **options: Any) -> Any:
    """As :func:`json.loads`, for which *data* that nests too deep is malformed."""
    return json.loads(_checked(data if isinstance(data, str) else _as_text(data), levels), **options)


def check_token(token: str) -> None:
    """Refuse a JWT whose header or claims nest too deep, for its library parses them itself.

    Anything else that is wrong with the token is for the library to find.
    """
    header, _, rest = token.partition(".")
    for part in (header, rest.rpartition(".")[0]):
        data = part.encode("utf-8", "surrogatepass")
        try:
            text = _as_text(base64.urlsafe_b64decode(data + b"=" * (-len(data) % 4)))
        except (binascii.Error, UnicodeDecodeError):
            continue
        _checked(text, MAX_NESTING)
