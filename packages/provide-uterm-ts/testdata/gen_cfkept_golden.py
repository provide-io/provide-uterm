#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-cloudflare
"""Generate the golden corpus for what a Worker keeps of a long text that was printed.

A Worker keeps a session's output as the hosted server does: redacted by the
default rules, and then at most 8192 characters of it (corpora
``stream_redaction`` and ``workerframes``). What a frame holds may be far longer,
and reading it all would take the object's time, so only the first 16384
characters are looked through.

**A secret may be cut off there**, and no rule knows the piece that is left. As
long as redacting makes the text no shorter, that piece lies beyond what is
kept. When it does make it shorter, everything moves forward, so what stands
after the last place where a secret can have ended is left out: a blank, the end
of a line, one of ``,`` ``;`` ``&``, or the marker of a secret.

Each row has its ``input`` as pieces, each with how often it is repeated. Of what
is kept it has the length in characters (code points), the last 40 of them, and the
SHA-256 of its UTF-8.

Usage (from the repository root)::

    uv run --package provide-uterm-cloudflare python \\
        packages/provide-uterm-ts/testdata/gen_cfkept_golden.py
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path
from typing import Any

from provide.uterm.cloudflare.state._kept_output import kept_of

OUT = Path(__file__).with_name("cfkept_golden.json")

LOOKED_THROUGH = 16384
KEPT = 8192

_LINE = "b3BlbnNzaC1rZXktdjEAAAAA"
_KEY = "\n".join(["-----BEGIN RSA PRIVATE KEY-----", *[_LINE] * 20, "-----END RSA PRIVATE KEY-----"])
_TOKEN = "ghp_" + "a1B2c3D4e5F6" * 3
# Of its 108 characters 14 are left, whatever comes after it.
_LONG = f"eyJ{'p' * 32}.eyJ{'q' * 32}.{'r' * 36}"
_JWT = f"eyJ{'a' * 997}.eyJ{'b' * 997}.{'c' * 1000}"

# A secret, and how much of it stands before the cut.
_CUT: tuple[tuple[str, str, int], ...] = (
    ("an AWS key id", "AKIA" + "ABCDEFGH" * 2, 19),
    ("an AWS secret", "aws_secret_access_key=" + "wJalrXUtnF" * 4, 22 + 39),
    ("a GitHub token", _TOKEN, 39),
    ("a Slack token", "xoxb-123456789012-123456789012-" + "abcdefghij" * 2, 31 + 19),
    ("a JWT", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpM", 49),
    ("a token", "token=" + "s3cr3t" * 4, 6 + 7),
    ("an API key", "api_key=" + "s3cr3t" * 4, 8 + 5),
    ("a password", "password=" + "s3cr3t" * 4, 9 + 5),
    ("a private key", _KEY, 200),
    ("the last line of a private key", _KEY, len(_KEY) - 5),
)
_BETWEEN = ("a comma", ","), ("a bar", "|"), ("a blank", " "), ("a new line", "\n")


def _cut_off(secret: str, there: int, between: str) -> list[list[Any]]:
    """A text that becomes shorter, whose looked-through part ends *there* in *secret*."""
    unit = _LONG + between
    left = LOOKED_THROUGH - there - len(between)
    many = left // len(unit) - 1
    return [
        [unit, many],
        ["-", left - many * len(unit)],
        # In two pieces, so that nobody's search for secrets finds one in the corpus.
        [between + secret[:8], 1],
        [secret[8:] + between, 1],
        ["and so on" + between, 9],
    ]


ROWS: list[tuple[str, list[list[Any]]]] = [
    *[
        (f"{name} cut off, after {what}", _cut_off(secret, there, between))
        for name, secret, there in _CUT
        for what, between in _BETWEEN
    ],
    ("many JWTs with blanks between them", [[f"{_JWT} ", 40]]),
    ("many JWTs with nothing but bars between them", [[f"{_JWT}|", 40]]),
    ("many private keys", [[f"{_KEY}\n", 60]]),
    ("words after secrets", [[f"{_LONG} ", 100], ["word ", 9000]]),
    ("one word that is longer than all that is looked through", [["b", 100_000]]),
    ("such a word after a short one", [["a ", 1], ["b", 100_000]]),
    ("such a word after secrets", [[f"{_LONG} ", 100], ["b", 100_000]]),
    ("secrets that become longer", [["pwd=a,", 7000]]),
    ("characters beyond the first plane", [["\U0001f600", 20_000]]),
    ("such characters after secrets", [[f"{_LONG} ", 100], ["\U0001f600 ", 20_000]]),
    (
        "as much as is looked through, its last word a whole one",
        [[f"{_LONG} ", 148], ["-", 234], [" token=" + "s3cr3t" * 2, 1]],
    ),
    ("exactly as much as is kept", [["x", KEPT]]),
    ("one more than is kept", [["x", KEPT + 1]]),
    ("the beginning of a secret over and over", [["eyJ-", 50_000]]),
]


def _row(name: str, pieces: list[list[Any]]) -> dict[str, Any]:
    kept = kept_of("term", {"data": "".join(text * times for text, times in pieces)})["data"]
    return {
        "name": name,
        "input": pieces,
        "chars": len(kept),
        "end": kept[-40:],
        "sha256": hashlib.sha256(kept.encode()).hexdigest(),
    }


def main() -> None:
    golden = {
        "generator": "packages/provide-uterm-ts/testdata/gen_cfkept_golden.py",
        "looked_through": LOOKED_THROUGH,
        "kept": KEPT,
        "rows": [_row(name, pieces) for name, pieces in ROWS],
    }
    OUT.write_text(json.dumps(golden, indent=2, sort_keys=True, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
