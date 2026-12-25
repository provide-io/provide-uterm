#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the patterns that callers give.

A pattern chooses the events of a watch or of a webhook, or says what a guarded
send waits for. The search runs in the event loop: with ``(a+)+``, or with
``(a|a)`` 26 times, it is not slow, it ends the service for everybody.

So a pattern is taken only if it cannot take long:

* It is no longer than the limit, which is 256 characters in ``patterns``.
* It is a regular expression as Python has them. ``error`` is
  ``not a valid regex`` where it is none.
* From one place on it can be tried in at most 10,000 ways, and it is at most
  that long; otherwise ``error`` is ``may take too long``. Parts that stand one
  after the other multiply their ways, alternatives add them. What is repeated
  has as many ways as there are numbers of times, at most 1000, and if it has
  several ways itself, one more than those to the power of the most times.
  The length is that of the shortest text, where an empty part counts as one.

Whoever has an engine that cannot go astray refuses the same patterns: a
webhook that one server takes, the next one takes too.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_pattern_safety_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from provide.uterm.server._patterns import compile_bounded

OUT = Path(__file__).with_name("pattern_safety_golden.json")

PATTERNS: list[tuple[str, str]] = [
    # -- plain patterns that must keep working ------------------------------
    ("empty", ""),
    ("literal", "hello"),
    ("single quantifier", "a+"),
    ("star", "a*"),
    ("optional", "a?"),
    ("character class", "[a-z]+"),
    ("class containing a paren", "[()]+"),
    ("class containing a bracket", "[]]+"),
    # A class inside a group: its contents are literals, so neither the
    # alternation nor the quantifier inside it belongs to the group.
    ("group wrapping a class with a pipe", "([|])+"),
    ("group wrapping a class with a plus", "([a+])+"),
    ("group wrapping a class with parens", "([()])+"),
    ("escaped paren", r"\(a\)+"),
    ("escaped backslash", r"\\+"),
    ("anchored prompt", r"^\$ $"),
    ("group without a quantifier", "(abc)"),
    ("quantified plain group", "(abc)+"),
    ("alternation at top level", "a|b"),
    ("alternation, unquantified group", "(a|b)"),
    ("counted quantifier", "a{2,3}"),
    ("counted group", "(abc){2}"),
    ("open-ended count", "a{2,}"),
    ("dot star", ".*"),
    # -- the unsafe shapes ---------------------------------------------------
    ("a prompt with three repeats in it", r"(?m)^[\w.-]+@[\w.-]+:.*[$#] $"),
    ("nested quantifier", "(a+)+"),
    ("nested star", "(a*)*"),
    ("nested counted", "(a+){2}"),
    ("quantified alternation", "(a|b)+"),
    ("quantified alternation, counted", "(a|b){3}"),
    ("nested through a non-capturing group", "(?:a+)+"),
    ("nested through a lookahead", "(?=(a+))+"),
    ("nested through a double group", "((a+))+"),
    ("alternation through a double group", "((a|b))+"),
    ("alternation through a named group", "(?P<x>a|b)+"),
    ("nested through a lookbehind", "(?<=(a+))+"),
    ("negative lookahead", "(?!(a+))+"),
    ("nested through a negative lookbehind", "(?<!(a+))+"),
    ("unterminated named group", "(?P<x"),
    ("unterminated named group with a quantifier", "(?P<x a+)+"),
    # -- boundary cases around the counted-quantifier sniff ------------------
    ("brace that is not a quantifier", "a{foo}"),
    ("unclosed brace", "a{2"),
    ("empty braces", "a{}"),
    ("brace with a trailing comma", "a{2,}"),
    ("brace with only a comma", "a{,}"),
    ("brace after a group, not a quantifier", "(a+){foo}"),
    ("brace after a group, counted", "(a+){1,2}"),
    # str.isdigit() is not ASCII-only: these are digits to CPython and would
    # be rejected by a JavaScript \d test, which changes whether the brace
    # counts as a quantifier at all.
    ("arabic-indic digit count", "(a+){٣}"),
    ("superscript digit count", "(a+){²}"),
    # RUF001: the confusable character is the point of the case.
    ("fullwidth digit count", "(a+){３}"),  # noqa: RUF001
    # -- structural oddities -------------------------------------------------
    ("unbalanced close paren", "a)+"),
    ("unbalanced open paren", "(a+"),
    ("inline flags", "(?i)a+"),
    ("quantifier with no preceding token", "+"),
    ("escaped quantifier after a group", r"(a+)\+"),
    ("literal resets the group memory", "(a+)x+"),
    ("alternation outside the group", "(a)|b+"),
    # -- how much there is to try --------------------------------------------
    ("the same twice over, 26 times", "(a|a)" * 26),
    ("the same twice over, 13 times", "(a|a)" * 13),
    ("the same twice over, 14 times", "(a|a)" * 14),
    ("optional, 13 times", "a?" * 13),
    ("optional, 14 times", "a?" * 14),
    ("a hundred times a hundred", "a{0,99}a{0,99}"),
    ("one more than that", "a{0,99}a{0,100}"),
    ("one repeat without a limit", "foo.*bar"),
    ("two of them", ".*foo.*"),
    ("one and a count of ten", "a*b{0,9}"),
    ("one and a count of eleven", "a*b{0,10}"),
    ("as long as may be", "a{10000}"),
    ("longer than that", "a{10001}"),
    ("nothing, very often", "(?:(?:){60000}){60000}"),
    ("alternatives add up", "(?:a*|b*|c*)d{0,2}"),
    ("alternatives of several letters, repeated", "(?:foo|bar){3}"),
    ("alternatives of several letters, without a limit", "(?:foo|bar)+"),
    ("a repeat that gives nothing back", "a++b*"),
    ("a group that gives nothing back", "(?>a+)b"),
    ("a lazy repeat of a repeat", "(a+)*?b"),
    ("a condition", "(a)?(?(1)b|c)"),
    ("a condition with much in it", "(a+)(?(1)b*|c)"),
    ("a reference", r"(\w)\1"),
    ("a count upside down", "a{2,1}"),
    ("a count that no computer has", "a{99999999999999999999}"),
    ("the longest", "a" * 256),
    ("one longer", "a" * 257),
]


def main() -> int:
    """Write the golden corpus and report the case count."""
    records: list[dict[str, Any]] = []
    for name, pattern in PATTERNS:
        try:
            compile_bounded(pattern, 256)
            records.append({"name": name, "pattern": pattern, "safe": True, "error": None})
        except ValueError as exc:
            records.append({"name": name, "pattern": pattern, "safe": False, "error": str(exc)})

    payload = {
        "generator": "packages/provide-uterm-ts/testdata/gen_pattern_safety_golden.py",
        "patterns": records,
    }
    OUT.write_text(json.dumps(payload, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    unsafe = sum(1 for record in records if not record["safe"])
    print(f"wrote {OUT} ({len(records)} patterns, {unsafe} rejected)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
