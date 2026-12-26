#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The hosted server's default rules for what is a secret in a text.

A copy of ``provide.uterm.server.bridge.hub.redaction_defaults``, which cannot
be imported here: the package it is in needs fastapi and pydantic, and a Worker
has neither. ``test_redaction_rules.py`` holds the two to each other.
"""

from __future__ import annotations

import re
from bisect import bisect_right

# What a secret looks like, and what is put in its place.
RULES: tuple[tuple[str, str], ...] = (
    (r"\b(?:AKIA|ASIA|AROA|AIDA|AGPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}\b", "[AWS_ACCESS_KEY_REDACTED]"),
    (
        r"(?i:aws[_ -]?secret[_ -]?access[_ -]?key\s*[:=]\s*['\"]?[A-Za-z0-9/+=]{40}['\"]?)",
        "[AWS_SECRET_REDACTED]",
    ),
    (r"\bgh[opusr]_[A-Za-z0-9_]{36,251}\b", "[GITHUB_TOKEN_REDACTED]"),
    (r"\bxox[abeprs]-(?:[0-9]+-){2,}[A-Za-z0-9-]{20,}\b", "[SLACK_TOKEN_REDACTED]"),
    (
        (
            r"\beyJ[A-Za-z0-9_-][A-Za-z0-9_]*(?:-[A-Za-z0-9_]*){0,32}"
            r"\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b"
        ),
        "[JWT_REDACTED]",
    ),
    (
        (
            r"-----BEGIN (?:RSA |DSA |EC |OPENSSH |PGP )?PRIVATE KEY-----"
            r"(?:[\s\S]*?-----END (?:RSA |DSA |EC |OPENSSH |PGP )?PRIVATE KEY-----|[\s\S]*)"
        ),
        "[PRIVATE_KEY_REDACTED]",
    ),
    (r"(?i:\bauthorization\s*:\s*bearer\s+([A-Za-z0-9._\-+/=]+))", "Authorization: Bearer [REDACTED]"),
    (r"(?i:\b(?:password|passwd|pwd)\s*[:=]\s*['\"]?(\S{1,128}?)['\"]?(?=\s|$|,|;|&))", "[PASSWORD_REDACTED]"),
    (r"(?i:\bapi[_-]?key\s*[:=]\s*['\"]?(\S{6,128}?)['\"]?(?=\s|$|,|;|&))", "[API_KEY_REDACTED]"),
    (r"(?i:\btoken\s*[:=]\s*['\"]?(\S{8,256}?)['\"]?(?=\s|$|,|;|&))", "[TOKEN_REDACTED]"),
)

_ANY = re.compile("|".join(f"({pattern})" for pattern, _ in RULES))
# The group of each rule. The groups of its own pattern come after it.
_GROUPS = [1 + sum(1 + re.compile(pattern).groups for pattern, _ in RULES[:index]) for index in range(len(RULES))]


def redact(text: str) -> str:
    """*text* without the secrets that can be told by their looks."""
    return _ANY.sub(lambda found: RULES[bisect_right(_GROUPS, found.lastindex or 1) - 1][1], text)
