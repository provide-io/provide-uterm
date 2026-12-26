#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Verify the default redaction ruleset blocks the credential formats it claims to."""

from __future__ import annotations

import re
import time

import pytest
from hypothesis import given
from hypothesis import strategies as st

from provide.uterm.server.bridge.hub.redaction import StreamRedactor
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules


@pytest.fixture()
def redactor() -> StreamRedactor:
    return StreamRedactor(default_rules())


@pytest.mark.parametrize(
    ("clear", "redaction_marker"),
    [
        ("AKIAIOSFODNN7EXAMPLE", "[AWS_ACCESS_KEY_REDACTED]"),  # pragma: allowlist secret
        ("export AKIAQWERTYUIOPASDFGH", "[AWS_ACCESS_KEY_REDACTED]"),  # pragma: allowlist secret
        ("ASIAIOSFODNN7EXAMPLE", "[AWS_ACCESS_KEY_REDACTED]"),  # pragma: allowlist secret
        (
            'aws_secret_access_key="wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"',
            "[AWS_SECRET_REDACTED]",
        ),
        ("ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", "[GITHUB_TOKEN_REDACTED]"),
        ("gho_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "[GITHUB_TOKEN_REDACTED]"),
        ("ghs_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "[GITHUB_TOKEN_REDACTED]"),
        ("xoxb-12345-67890-abcdefghijklmnopqrstuv", "[SLACK_TOKEN_REDACTED]"),  # pragma: allowlist secret
        (
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature_part_here",
            "[JWT_REDACTED]",
        ),
        ("password=hunter2", "[PASSWORD_REDACTED]"),
        ('PASSWORD="hunter2"', "[PASSWORD_REDACTED]"),
        ("pwd: hunter2", "[PASSWORD_REDACTED]"),
        ("api_key=abc123def456ghi789", "[API_KEY_REDACTED]"),
        ("API-KEY: xyz_secret_value_12345", "[API_KEY_REDACTED]"),
        ("token=abcd1234efgh5678ijkl9012", "[TOKEN_REDACTED]"),
        (
            "Authorization: Bearer eyJhbG.eyJzd.QwE",
            "Authorization: Bearer [REDACTED]",
        ),
    ],
)
def test_default_rules_redact_known_secret_formats(redactor: StreamRedactor, clear: str, redaction_marker: str) -> None:
    out = redactor.redact(clear)
    assert redaction_marker in out, f"expected {redaction_marker!r} in {out!r}"


def test_pem_private_key_block_is_redacted(redactor: StreamRedactor) -> None:
    pem = (
        "-----BEGIN OPENSSH PRIVATE KEY-----\n"
        "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\n"
        "QyNTUxOQAAACDB+...\n"
        "-----END OPENSSH PRIVATE KEY-----"
    )
    out = redactor.redact(f"prelude\n{pem}\nepilogue")
    assert "[PRIVATE_KEY_REDACTED]" in out
    assert "BEGIN OPENSSH" not in out
    assert "prelude" in out
    assert "epilogue" in out


@pytest.mark.parametrize(
    "clear",
    [
        "ssh user@host",
        "uterm server --config server.toml",
        "AKIA",
        "AKIA1234",
        "ghp_short",
        "xoxb-only-one-segment",
        "the password is on the post-it",
    ],
)
def test_default_rules_do_not_redact_innocuous_text(redactor: StreamRedactor, clear: str) -> None:
    assert redactor.redact(clear) == clear


def test_default_rules_load_without_errors() -> None:
    rules = default_rules()
    assert len(rules) >= 10, "fewer rules than expected; check for silent drops"
    for rule in rules:
        assert "[" in rule.replacement
        assert "]" in rule.replacement
        assert "\\1" not in rule.replacement


_BEGIN, _END = "-----BEGIN EC PRIVATE KEY-----", "-----END EC PRIVATE KEY-----"  # pragma: allowlist secret


@pytest.mark.parametrize(
    ("clear", "redacted"),
    [
        (f"a\n{_BEGIN}\nMHcCAQEE", "a\n[PRIVATE_KEY_REDACTED]"),
        (f"a {_BEGIN}", "a [PRIVATE_KEY_REDACTED]"),
        (f"{_BEGIN}{_END} b", "[PRIVATE_KEY_REDACTED] b"),
        (f"{_BEGIN}\nMHc\n{_END} b {_BEGIN}\nMHc", "[PRIVATE_KEY_REDACTED] b [PRIVATE_KEY_REDACTED]"),
        (f"{_BEGIN}\nMHc\n{_BEGIN}\nMHc\n{_END} b", "[PRIVATE_KEY_REDACTED] b"),
        (f"MHcCAQEE\n{_END}", f"MHcCAQEE\n{_END}"),
    ],
)
def test_a_private_key_without_its_end_is_redacted_too(redactor: StreamRedactor, clear: str, redacted: str) -> None:
    assert redactor.redact(clear) == redacted


@pytest.mark.parametrize(
    ("clear", "redacted"),
    [
        ("x-eyJa.eyJb.c", "x-[JWT_REDACTED]"),
        ("eyJ-eyJa.eyJb.c", "[JWT_REDACTED]"),
        # No header of a token has even one: JSON gives "-" only for a "~" or a ">".
        ("eyJa" + "-b" * 32 + ".eyJb.c", "[JWT_REDACTED]"),
        ("eyJa" + "-b" * 33 + ".eyJb.c", "eyJa" + "-b" * 33 + ".eyJb.c"),
        ("eyJ" + "a" * 20_000 + ".eyJ" + "b-" * 20_000 + ".c-", "[JWT_REDACTED]-"),
        ("eyJ.eyJb.c", "eyJ.eyJb.c"),
        ("eyJa.eyJb.-", "eyJa.eyJb.-"),
    ],
)
def test_what_a_token_may_be(redactor: StreamRedactor, clear: str, redacted: str) -> None:
    assert redactor.redact(clear) == redacted


@given(st.lists(st.sampled_from(["eyJ", "-", ".", "a", "_", " "]), max_size=32).map("".join))
def test_a_token_is_told_as_if_nothing_were_counted(text: str) -> None:
    [rule] = [rule for rule in default_rules() if rule.replacement == "[JWT_REDACTED]"]
    uncounted = r"\beyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b"
    assert re.sub(rule.pattern, "*", text) == re.sub(uncounted, "*", text)


def _takes_s(redactor: StreamRedactor, text: str) -> float:
    def once() -> float:
        began = time.thread_time()
        redactor.redact(text)
        return time.thread_time() - began

    return min(once() for _ in range(3))


@pytest.mark.parametrize(
    "again",
    [
        "eyJ-",
        "eyJ-a.",
        "eyJ-eyJ-eyJ-.eyJ-",
        f"{_BEGIN}\n",
        "-----BEGIN ",
        "authorization: bearer ",
        "authorization:  ",
        "password=",
        "pwd:' ",
        "api_key=a-",
        "token=a-",
        "xoxb-1-1-",  # pragma: allowlist secret
        "xoxb-1-",
        "ghp_a",
        "aws_secret_access_key = ",
    ],
)
def test_the_time_grows_with_the_text_and_not_faster(redactor: StreamRedactor, again: str) -> None:
    short, long = (again * (chars // len(again)) for chars in (100_000, 400_000))
    took_s = _takes_s(redactor, long)
    assert took_s < 2
    # Four times the text: sixteen times as long, if every start read all the rest.
    assert took_s < 8 * _takes_s(redactor, short)


def test_the_longest_run_after_many_starts_is_read_a_few_times_only(redactor: StreamRedactor) -> None:
    assert _takes_s(redactor, "eyJ-" * 40_000 + ".eyJ" + "a" * 160_000 + "!") < 2
