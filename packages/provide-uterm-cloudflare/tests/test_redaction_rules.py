#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The Worker's copy of the redaction rules says what the hosted server's does."""

from __future__ import annotations

import pytest
from provide.uterm.cloudflare.api._redaction_rules import RULES, redact

from provide.uterm.server.bridge.hub.redaction import StreamRedactor
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules

_KEY = "PRIVATE KEY-----"
SECRETS = [
    "AKIA" + "Q" * 16,
    "aws_secret_access_key = '" + "a" * 40 + "'",
    "ghp_" + "a" * 36,
    "-".join(["xoxb", "1", "2", "a" * 20]),
    "eyJa.eyJb.c",
    f"-----BEGIN RSA {_KEY}\nabc\n-----END RSA {_KEY}",
    "Authorization: Bearer abc.def",
    "password=hunter2",
    "api_key: abcdefgh",
    "token=abcdefgh",
]


def test_the_rules_are_the_same() -> None:
    assert [(rule.pattern, rule.replacement) for rule in default_rules()] == list(RULES)


@pytest.mark.parametrize(("secret", "marker"), list(zip(SECRETS, (marker for _, marker in RULES), strict=True)))
def test_each_secret_is_replaced(secret: str, marker: str) -> None:
    text = f"before {secret} after"
    assert redact(text) == f"before {marker} after" == StreamRedactor(default_rules()).redact(text)


def test_all_of_them_at_once() -> None:
    text = " ".join([*SECRETS, "and nothing else"])
    assert redact(text) == " ".join([*(marker for _, marker in RULES), "and nothing else"])
