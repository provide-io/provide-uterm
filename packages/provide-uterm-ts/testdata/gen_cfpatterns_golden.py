#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate golden vectors for the patterns that callers give the Worker.

How much there is to try of each pattern, as the Python Worker counts it, and
whether it takes the pattern for it.

Regenerate with:
    uv run --package provide-uterm-cloudflare python \
        packages/provide-uterm-ts/testdata/gen_cfpatterns_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path

from provide.uterm.cloudflare.api import _patterns

MAX_LENGTH = 256

PATTERNS = [
    # What somebody would look for.
    "",
    "error",
    "error|failed",
    "err|fail|",
    r"(?:^|\s)\berror\b",
    r"(error|fail(ed|s)?)\s*:",
    r"password:\s*$",
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}",
    r"[0-9a-f]{40}",
    r"user.*denied",
    r"^\$ |^# ",
    r"(\w)\1",
    r"(?<!no )error",
    r"\(\[\]\)\|",
    r"[)\]|(]+x",
    # What all alternatives begin with, and alternatives of one character each.
    "(a|b)+",
    "(ab|ac)+",
    "(ab|a)+",
    "(ab|ab)",
    "(a|ab|abc)",
    r"(a|\d|[xy])+",
    r"(a|.)+",
    r"(a|[^x])+",
    "(a|^)b",
    "(a|$)b",
    r"(a|\b)b",
    r"(a|\B)b",
    r"(c)(a|\1)+",
    r"((a)|(a))",
    "(a?|a?)",
    "(aa|bb)",
    "(abc|abd|ab)",
    "(?:a|b)c|(?:a|b)d",
    "(?:a|b)c|(?:a|d)d",
    "(ab|ac|bd)",
    "(a?|a*)",
    "((?:a)|b)+",
    "((?:a|b)|c)+",
    # How often something is repeated.
    "a?",
    "a??",
    "a*",
    "a+?",
    "a{3}",
    "a{2,}",
    "a{2,5}",
    "a{0}",
    "a{0,2000}",
    "(a?){3}",
    "(a?){0}",
    "(ab){3}c",
    "(?:ab){3}c",
    "(?:){7}",
    "(?=a*b)c",
    "(?!a*b)c",
    "a{x}",
    r"\x41{3}\u0041{4}",
    # The most there may be, and one more.
    ".*[ab]{0,9}",
    ".*[ab]{0,10}",
    "a{10000}",
    "a{10001}",
    "(?:a{100}){100}",
    # What may take long.
    "(a+)+$",
    "(a|a)+$",
    "(a|aa)*b",
    "(a|a)" * 30 + "b",
    "a?" * 30 + "a" * 30,
    "[^x]*[^x]*[^x]*x",
    ".*.*.*b",
    "(?=(a+))+b",
    "((a?){9}){9}b",
    "(?:(?:){60000}){60000}",
    "(?:a{1,900}){1,9}b",
    "(a+)*?b",
    # What is no pattern, or too long a one.
    "(",
    "[a",
    "a{2,1}",
    "*",
    "a" * MAX_LENGTH,
    "a" * (MAX_LENGTH + 1),
]


def _row(pattern: str) -> dict[str, object]:
    row: dict[str, object] = {"pattern": pattern}
    try:
        _patterns.compile_filter(pattern, MAX_LENGTH)
    except ValueError as exc:
        row["problem"] = str(exc)
        if row["problem"] != "may take too long":
            return row
    row["ways"], row["length"] = _patterns._effort(_patterns._parser.parse(pattern))
    return row


def main() -> None:
    data = {"max_length": MAX_LENGTH, "patterns": [_row(pattern) for pattern in PATTERNS]}
    out = Path(__file__).parent / "cfpatterns_golden.json"
    out.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {out} ({len(PATTERNS)} patterns)")


if __name__ == "__main__":
    main()
