#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-cloudflare
"""Generate the golden corpus for how a Worker writes a resume token.

The two Workers may take each other's place over the same storage, so a token of
one is good at the other. It is ``random.mark``. The mark says whom it was given
to: the SHA-256, in base64url without padding, of the JSON text, without blanks,
of a list. That holds the random part, and then the issuer, the tenant and the
name of the person, each null where there is none; or, of somebody who did not
sign in, the digest of the link that they came with, or null without one.

``visitor`` is who opened the terminal, as it stands on the socket (corpus
``cfattach``). What a person may do and until when they are signed in, or the
link that they have as well, makes no other token.

Whom a token is good for is in the corpus ``resumerights``.

Usage (from the repository root)::

    uv run --package provide-uterm-cloudflare python \\
        packages/provide-uterm-ts/testdata/gen_cfresumetoken_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from provide.uterm.cloudflare.auth.resume_token import mark_of
from provide.uterm.cloudflare.auth.visitor import Visitor

OUT = Path(__file__).with_name("cfresumetoken_golden.json")

RANDOM = "r" * 43
ANN = {"subjectId": "ann", "roles": ["admin"], "tenantId": "acme", "issuer": "https://idp.example"}
LINK = {"role": "admin", "digest": "d1" * 32}

ROWS: list[tuple[str, dict[str, Any]]] = [
    ("a person", {"principal": ANN}),
    (
        "the same with less to do, a sign-in that ends and a link",
        {"principal": {**ANN, "roles": ["viewer"], "signedInUntil": 1_900_000_000}, "link": LINK},
    ),
    ("a person of no tenant", {"principal": {"subjectId": "ann", "roles": [], "issuer": ANN["issuer"]}}),
    ("a person of no issuer", {"principal": {"subjectId": "ann", "roles": [], "tenantId": "acme"}}),
    ("a name alone", {"principal": {"subjectId": "ann", "roles": []}}),
    (
        "a name with signs that JSON writes in its own way",
        {"principal": {**ANN, "subjectId": 'a"b\\c/d\n\t\x01\x7f<&>'}},
    ),
    ("a name beyond ASCII", {"principal": {**ANN, "subjectId": "Zoë 東京 \U0001f600 \u2028"}}),
    ("a name with half a surrogate pair", {"principal": {**ANN, "subjectId": "a\ud83d"}}),
    ("whoever has a link", {"link": LINK}),
    ("the same when the link ends", {"link": {**LINK, "expiresAt": 1_900_000_000}}),
    ("whoever has another link", {"link": {**LINK, "digest": "d2" * 32}}),
    ("somebody with neither", {}),
]


def main() -> None:
    golden = {
        "generator": "packages/provide-uterm-ts/testdata/gen_cfresumetoken_golden.py",
        "tokens": [
            {"name": name, "visitor": visitor, "token": f"{RANDOM}.{mark_of(RANDOM, Visitor.read(visitor))}"}
            for name, visitor in ROWS
        ],
    }
    OUT.write_text(json.dumps(golden, indent=2, sort_keys=True, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
