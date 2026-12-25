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
* A search from one place on takes at most 12,000 steps, if it fails as late as
  it can; otherwise ``error`` is ``may take too long``. ``_patterns.py`` beside
  the server says how they are counted, and is short enough to be ported line
  by line. In a nutshell: whatever follows a part is tried again for each way in
  which that part can match. A repeat without a limit has 1000 of them, but only
  one if what comes next cannot match what is repeated (``[^:]*:``) or if the
  pattern ends there (``.*foo.*``), and a repeat behind a character that it does
  not match (``.*>\\s*``) goes through the text once, not once for each ``>``.
  Several ways to match a repeated group make it hopeless.
* If it begins with ``^`` it is tried once in each line only, so it may take
  12,000 steps for each character of the line, for lines of 10, 100 and 1000,
  if it cannot go through line after line.

``patterns`` has no flags, as a watch and a webhook; ``prompts`` and ``random``
have ``flags``: those of a guarded send are IGNORECASE and MULTILINE (``im``).
What people wait for, ``prompts``, has to be taken. ``random`` is there to compare
the count where nobody would look.

Whoever has an engine that cannot go astray refuses the same patterns: a
webhook that one server takes, the next one takes too.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_pattern_safety_golden.py
"""

from __future__ import annotations

import functools
import json
import re
from pathlib import Path
from random import Random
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
    ("optional, 14 times, and one that is not", "a?" * 14 + "b"),
    ("a hundred times a hundred", "a{0,99}a{0,99}b"),
    ("more than that", "a{0,99}a{0,120}b"),
    ("one repeat without a limit", "foo.*bar"),
    ("one before it and one after", ".*foo.*"),
    ("one between two", ".*foo.*bar"),
    ("one that has to be there at the end", ".*foo.+"),
    ("one and a count of nine", "a*a{0,8}b"),
    ("one and a count of eleven", "a*a{0,11}b"),
    ("as long as may be", "a{12000}"),
    ("longer than that", "a{12001}"),
    ("ends where it must", "[^:]*:[^:]*:[^:]*:"),
    ("need not end there", "[^:]*:?[^:]*:?x"),
    ("the next may be missing", "a*(ba*)?c"),
    ("behind what it does not match", r".*>\s*$"),
    ("behind what it does match", r".*\s\s*$"),
    ("alternatives that begin with different letters", "(?:foo|bar)a*b"),
    ("alternatives that do not", "(?:foo|fa)*a*b"),
    ("one alternative may be empty", "(?:foo|)*x"),
    ("in each line", "^a*a*b"),
    ("in each line, and too much in it", "^a*a*a*b"),
    ("in each line, ways that lines do not matter for", "^" + "(a|a)" * 17 + "b"),
    ("a k that is not ASCII", "(?i)\u212a*k*k*x"),
    ("a k that is none", "\u212a*k"),
    ("a letter that is not ASCII", "[^\u00e9]*\u00e9"),
    ("a sign that is not ASCII", "\\w*\u276f"),
    ("a digit that is not ASCII", "\\D*\u0663"),
    ("a space that is not ASCII", "\\S*\u2003"),
    ("only ASCII", "(?a)\\w*\u00e9"),
    ("a dot and a new line", r"(?:.*\n){5}x"),
    ("a dot that matches a new line", r"(?s)(?:.*\n){5}x"),
    ("flags for a part of it", r"(?s:.*)\n(?-s:.*)\nx"),
    ("a reference to a long one", r"(a*)\1b"),
    ("looks far ahead each time", r"(?:a(?=\w*!))+"),
    ("nothing, very often", "(?:(?:){60000}){60000}"),
    ("alternatives add up", "(?:a*|b*|c*)d{0,2}"),
    ("alternatives of several letters, repeated", "(?:foo|bar){3}"),
    ("alternatives of several letters, without a limit", "(?:foo|bar)+"),
    ("a repeat that gives nothing back", "a++b*"),
    ("a group that gives nothing back", "(?>a+)b"),
    ("a lazy repeat of a repeat", "(a+)*?b"),
    ("a condition", "(a)?(?(1)b|c)"),
    ("a condition with much in it", "(a+)(?(1)a*|c)d"),
    ("a reference", r"(\w)\1"),
    ("a count upside down", "a{2,1}"),
    ("a count that no computer has", "a{99999999999999999999}"),
    ("the longest", "a" * 256),
    ("one longer", "a" * 257),
]

# What people wait for before they type.
PROMPTS: list[str] = [
    r".*prompt.*",
    r"[$#>] ?$",
    r"[$#>%]\s*$",
    r".*[$#>]\s*$",
    r"^\w+@\w+:.*\$ $",
    r"^[\w.-]+@[\w.-]+:.*[$#] $",
    r"^(\([\w.-]+\)\s)?[\w.-]+@[\w.-]+:.*[$#]\s*$",
    r"\[\w+@\w+ [^\]]*\][$#]\s*$",
    r"^\[.*\]\s*[$#]\s*$",
    r"^.*@.*[$#>]\s*$",
    r"^.*% $",
    r"^\w+@\w+ .* % $",
    r"^➜\s+\S+",
    r"PS [A-Z]:\\.*>\s*$",
    r"^PS .*> ?$",
    r"^(>>>|\.\.\.) $",
    r"In \[\d+\]:\s*$",
    r"^\w+[=\-*!]?[#>] $",
    r"^\w+=[#>]\s*$",
    r"mysql>\s*$",
    r"^\S+[>#]\s*$",
    r"^\S+@\S+[>#]\s*$",
    r"^\w+(-\w+)*[#>]",
    r"^[\w.-]+(\(config[^)]*\))?[#>]\s*$",
    r"^[\w.-]+\((config|config-if)\)#\s*$",
    r"--More--",
    r"\[(yes|no)\]:\s*$",
    r"(?i)(login|username|password)\s*:\s*$",
    r"password.*:\s*$",
    r".*\(y/n\)\s*$",
    r"(?i)enter your (choice|selection).*:\s*$",
    r"Command \[.*\]\s*:",
    r"(your|main)\s+(choice|menu)\s*[:>]\s*$",
    r"Selection\s*\(.*\)\s*[?:]",
    r"Time\s+left:?\s*\[?\d+:\d+",
    r"<\d+hp\s+\d+m\s+\d+mv>",
    r"press\s+any\s+key",
    r"^\s*\d+\)\s+\w+",
]

_PARTS = ["a", " ", ":", r"\n", ".", r"\w", r"\s", "[^a]", r"[^\n]", "[a ]"]
_TIMES = ["*", "+", "*?", "?", "{0,9}", "{2,}", "{1,2}"]


def _random_pattern(random: Random, depth: int = 0) -> str:
    pattern = ""
    for _ in range(random.randint(1, 4)):
        part = random.choice(_PARTS)
        if depth < 2 and random.random() < 0.3:
            ways = [_random_pattern(random, depth + 1) for _ in range(random.randint(1, 2))]
            part = random.choice(["(", "(?:", "(?>"]) + "|".join(ways) + ")"
        pattern += part + (random.choice(_TIMES) if random.random() < 0.6 else "")
    return pattern


def _record(pattern: str, flags: str) -> dict[str, Any]:
    given = functools.reduce(int.__or__, (getattr(re, flag.upper()) for flag in flags), 0)
    try:
        compile_bounded(pattern, 256, given)
    except ValueError as exc:
        return {"pattern": pattern, "flags": flags, "safe": False, "error": str(exc)}
    return {"pattern": pattern, "flags": flags, "safe": True, "error": None}


def main() -> int:
    """Write the golden corpus and report the case count."""
    records: list[dict[str, Any]] = []
    for name, pattern in PATTERNS:
        try:
            compile_bounded(pattern, 256)
            records.append({"name": name, "pattern": pattern, "safe": True, "error": None})
        except ValueError as exc:
            records.append({"name": name, "pattern": pattern, "safe": False, "error": str(exc)})

    random = Random(1)  # nosec B311
    payload = {
        "generator": "packages/provide-uterm-ts/testdata/gen_pattern_safety_golden.py",
        "patterns": records,
        "prompts": [_record(pattern, flags) for pattern in PROMPTS for flags in ("", "im")],
        "random": [_record(random.choice(["", "^", ".*"]) + _random_pattern(random), "im") for _ in range(400)],
    }
    OUT.write_text(json.dumps(payload, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    unsafe = sum(1 for record in records if not record["safe"])
    print(f"wrote {OUT} ({len(records)} patterns, {unsafe} rejected)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
