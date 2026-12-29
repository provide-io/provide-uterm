#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-cloudflare
"""Generate the differential golden corpus for the Cloudflare Worker's prompt guards.

A guard is a pattern that a REST caller sends with its keys, and that is searched
for in the screen until it is there. The Worker's grammar is narrower than the
hosted server's: nothing whose cost is not bounded by the length of the screen.

``guards`` says of each pattern whether it is refused, how, and which screens it
matches. What an engine says of a pattern that does not compile is its own, so
only the kind of that refusal is recorded.

Usage (from the repository root)::

    uv run --package provide-uterm-cloudflare python \\
        packages/provide-uterm-ts/testdata/gen_cfguards_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from provide.uterm.cloudflare.api.http_routes._shared import (
    MAX_EXPECT_REGEX_LEN,
    PromptRegexError,
    compile_expect_regex,
)

OUT = Path(__file__).with_name("cfguards_golden.json")

SCREENS = ["", "$ ", "user@host:~$ ", "LOGIN: ", "login: ", "one\nlogin:\ntwo", "aaaa", "a|b", "a{,3}", "x\n"]

PATTERNS = [
    "",
    "login:",
    "^login:",
    r"\$ $",
    "a+",
    "a+b*",
    "a*",
    "a?",
    "a+?",
    "a|b",
    r"a\|b",
    "[|]",
    "[a|b]+",
    "(a)",
    "(a)+",
    "(a+)+",
    "(?i)login",
    "(?:a)",
    "(?=a)",
    r"(a)\1",
    r"\1",
    r"\9",
    r"\g<1>",
    r"\\1",
    r"[\1]",
    r"[\]|]",
    r"[\d]+",
    r"\+",
    r"\+\*",
    r"\d+",
    "a{3}",
    "a{2,3}",
    "a{2,}",
    "a{,3}",
    "a{3}b{2}",
    "a{3}b+",
    "a{2,3}b+",
    "a{,x}",
    "a{x}",
    "a{}",
    "a{",
    "a{3",
    "a}+",
    "{3}",
    "a{1,2,3}b+",
    "a{2,b+",
    "a{2,3b+",
    "[a]b+",
    "[a]b+c+",
    "[a]|b",
    "[a][|]",
    "[+*]b+",
    "[(?]",
    r"\(?a+",
    r"\\+a+",
    "a{2,3}b{x}",
    "a{\u0663}",
    "a{\u0662,\u0663}b+",
    "[",
    "(",
    ")",
    "*a",
    "a\\",
    "a" * MAX_EXPECT_REGEX_LEN,
    "a" * (MAX_EXPECT_REGEX_LEN + 1),
    "+" * (MAX_EXPECT_REGEX_LEN + 1),
]


def guard(pattern: str) -> dict[str, Any]:
    """What becomes of one pattern."""
    try:
        compiled = compile_expect_regex(pattern)
    except PromptRegexError as exc:
        row: dict[str, Any] = {"pattern": pattern, "refused": exc.kind}
        if exc.kind != "invalid":
            row["error"] = str(exc)
        return row
    if compiled is None:
        return {"pattern": pattern, "none": True}
    return {"pattern": pattern, "matches": [screen for screen in SCREENS if compiled.search(screen)]}


def main() -> None:
    corpus = {
        "max_length": MAX_EXPECT_REGEX_LEN,
        "screens": SCREENS,
        "guards": [guard(pattern) for pattern in PATTERNS],
    }
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
