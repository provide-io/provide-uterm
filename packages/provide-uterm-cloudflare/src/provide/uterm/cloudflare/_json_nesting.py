#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Reading JSON that came from outside: its nesting is checked before it is parsed."""

from __future__ import annotations

import json
import re
from typing import Any

# How deep a control frame may nest, as in the shared decoder, and any other JSON.
MAX_FRAME_NESTING = 32
MAX_NESTING = 64

_MARKS = re.compile(r'\\.|["\[\]{}]', re.DOTALL)


def nests_deeper(text: str, levels: int) -> bool:
    """Whether the objects and lists of a JSON *text* nest more than *levels* deep."""
    if text.count("[") + text.count("{") <= levels:
        return False
    depth = 0
    in_string = False
    for match in _MARKS.finditer(text):
        mark = match[0]
        if mark == '"':
            in_string = not in_string
        elif in_string:
            continue
        elif mark in "[{":
            depth += 1
            if depth > levels:
                return True
        elif mark in "]}":
            depth -= 1
    return False


def loads(data: str | bytes, levels: int = MAX_NESTING) -> Any:
    """As :func:`json.loads`, for which *data* that nests too deep is malformed."""
    text = data if isinstance(data, str) else data.decode(json.detect_encoding(data), "surrogatepass")
    if nests_deeper(text, levels):
        raise json.JSONDecodeError(f"nests deeper than {levels} levels", text, 0)
    return json.loads(text)
