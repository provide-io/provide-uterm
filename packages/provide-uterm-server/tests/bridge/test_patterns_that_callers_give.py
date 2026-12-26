#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A pattern that somebody gives does not keep the server busy.

The search runs in the event loop, where nothing can stop it and nothing else
goes on meanwhile. To watch a session is enough to give one.
"""

from __future__ import annotations

import re
import time
from collections.abc import Iterator
from pathlib import Path
from random import Random
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server import app as server_app
from provide.uterm.server._patterns import CostlyPatternError, compile_bounded, is_at_the_end_of, is_in_output
from provide.uterm.server.config import config_from_mapping

FINE = [
    "error",
    "error|failed",
    r"(?i)\berror\b",
    r"(error|fail(ed|s)?)\s*:",
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}",
    r"[0-9a-f]{40}",
    r"user.*denied",
    r"^\$ |^# ",
    r"(?P<what>ok|not ok) \d+",
    r"(\w)\1",
    r"(\w+) \1",
    r"(?<!no )error",
    r"(?>ab)c",
    r"(a)?(?(1)b|c)",
    "(a|b)+",
    "(?:foo|bar)+",
    r"(?:\w{1,9}\s){1,9}x",
    r"(?a)\w+é",
    r"(?i)\u017f+a",
    r"[^é]+é",
    "\u276f+ $",
    "\\w+\u2003+x",
    "\\D+\u0663",
    r"\d+\s",
    r"[^\s]+ ",
    "a{10000}",
    "a{0,99}a{0,99}",
    "a?" * 13,
    "a?" * 60,
    "",
]
# What people wait for before they type.
PROMPTS = [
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
GUARD = re.IGNORECASE | re.MULTILINE
COSTLY = [
    "(a+)+$",
    "(a|a)+$",
    "(a|aa)*b",
    "(a|a)" * 26,
    "^" + "(a|a)" * 26,
    "a?" * 14 + "b",
    "a{0,99}a{0,150}b",
    "a{12001}",
    "[^x]*[^x]*[^x]*x",
    ".*.*.*b",
    ".*foo.*bar",
    "(?=(a+))+b",
    "((a?){9}){9}b",
    "(?:(?:){60000}){60000}",
    "(?:a{1,900}){1,9}b",
    "(a+)*?b",
    "(a+)(?(1)a*|c)d",
    r"(a*)\1b",
    r"(?:a(?=\w*!))+",
    r"(?:\w+ )+x",
    r"(?i)k+\w*K+x",
    r"(?i)[\u017f]+s+s+x",
    r"(?i)[à-ý]+s+s+x",
    r"(?s).*\n.*x",
    # Each line, but on through all the others.
    r"(?m)^\s*\s*x",
    r"(?m)^(a*\n)*x",
    r"(?m)^(?=\s*x)a*a*b",
    r"(?m)^(\w*)a\1a*b",
]
NO_REGEX = ["(", "[a", "a{2,1}", "*", "a{99999999999999999999}", "(" * 128]
SLOW = "(a|a)" * 26


def _seconds(pattern: re.Pattern[str], *screens: str) -> float:
    began = time.process_time()
    for screen in screens:
        pattern.search(screen)
    return time.process_time() - began


@pytest.mark.parametrize("flags", [0, GUARD])
@pytest.mark.parametrize("pattern", [*FINE, *PROMPTS])
def test_a_pattern_with_little_to_try_is_taken_and_takes_no_time(pattern: str, flags: int) -> None:
    compiled = compile_bounded(pattern, 256, flags)
    assert compiled.pattern == pattern
    screens = ("a" * 8192, "a@" * 4096, "a>" * 4096 + "x", ">" * 4096 + " " * 4096 + "x", "\n" * 8191 + "x")
    assert _seconds(compiled, *screens) < 10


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


@pytest.mark.parametrize("seed", range(40))
def test_whatever_is_taken_takes_no_time(seed: int) -> None:
    """The worst that the rule let through took some seconds; what it is there for would never end."""
    random = Random(seed)  # nosec B311
    while True:
        try:
            compiled = compile_bounded(random.choice(["", "^", ".*"]) + _random_pattern(random), 256, GUARD)
        except CostlyPatternError:
            continue
        break
    units = ["".join(random.choices("a :\n", k=length)) for length in (1, 2, 5, 60)]
    assert _seconds(compiled, *(unit * (8191 // len(unit)) + "!" for unit in units)) < 20


@pytest.mark.parametrize("pattern", COSTLY)
def test_one_with_much_to_try_is_not(pattern: str) -> None:
    with pytest.raises(CostlyPatternError, match="^may take too long$"):
        compile_bounded(pattern, 256)


@pytest.mark.parametrize("pattern", NO_REGEX)
def test_one_that_is_none_is_not(pattern: str) -> None:
    with pytest.raises(ValueError, match="^not a valid regex$"):
        compile_bounded(pattern, 256)


def test_a_long_one_is_not() -> None:
    compile_bounded("a" * 256, 256)
    with pytest.raises(ValueError, match="^longer than 256 characters$"):
        compile_bounded("a" * 257, 256)


def test_the_flags_are_part_of_it() -> None:
    assert compile_bounded("b", 9, 2).search("AB")
    assert not compile_bounded("b", 9).search("AB")


async def test_a_long_output_is_searched_in_pieces() -> None:
    error = re.compile("error")
    assert not await is_in_output(error, "")
    assert await is_in_output(error, "an error")
    for before in (0, 4090, 8190, 20_000):
        assert await is_in_output(error, "." * before + "error" + "." * 20_000)
        assert await is_in_output(error, "." * before + "error")
    assert not await is_in_output(error, "." * 20_000)
    # Neither ends nor begins with a piece.
    assert not await is_in_output(re.compile("a$"), "a" * 20_000 + "b")
    assert await is_in_output(re.compile("b$"), "a" * 20_000 + "b")
    assert not await is_in_output(re.compile("^a"), "b" + "a" * 20_000)


def test_a_prompt_is_looked_for_at_the_end() -> None:
    assert is_at_the_end_of(re.compile("x"), "x" + "a" * 8191)
    assert not is_at_the_end_of(re.compile("x"), "x" + "a" * 8192)
    assert not is_at_the_end_of(re.compile("^a"), "x" + "a" * 8192)


@pytest.fixture
def client(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Iterator[TestClient]:
    monkeypatch.setattr(server_app, "_validate_frontend_assets", lambda *_a, **_k: None)
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": [{"session_id": "s1", "connector_type": "shell", "auto_start": False}],
            "recording": {"directory": str(tmp_path)},
        }
    )
    with TestClient(server_app.create_server_app(config)) as client:
        client.headers.update({"x-uterm-principal": "admin1", "x-uterm-role": "admin"})
        yield client


_WHY = {SLOW: "may take too long", "(": "not a valid regex"}


@pytest.mark.parametrize("pattern", _WHY)
def test_a_watch_refuses(client: TestClient, pattern: str) -> None:
    for what in ("watch", "stream"):
        answer = client.get(f"/api/sessions/s1/events/{what}", params={"pattern": pattern})
        assert (answer.status_code, answer.json()) == (422, {"detail": f"invalid pattern: {_WHY[pattern]}"})


@pytest.mark.parametrize(
    ("pattern", "why"), [*_WHY.items(), ("a" * 257, "longer than 256 characters"), (7, "not a string")]
)
def test_a_webhook_refuses(client: TestClient, pattern: Any, why: str) -> None:
    answer = client.post("/api/sessions/s1/webhooks", json={"url": "https://8.8.8.8/hook", "pattern": pattern})
    assert (answer.status_code, answer.json()) == (422, {"detail": f"invalid pattern: {why}"})


def test_a_guarded_send_and_a_fan_out_refuse(client: TestClient) -> None:
    class _Worker:
        async def send_text(self, _text: str) -> None:
            """Take it."""

    client.portal.call(client.app.state.uterm_hub.register_worker, "s1", _Worker())  # type: ignore
    lease = client.post("/worker/s1/hijack/acquire", json={"owner": "me"}).json()["hijack_id"]
    sent = client.post(f"/worker/s1/hijack/{lease}/send", json={"keys": "x", "expect_regex": SLOW})
    assert (sent.status_code, sent.json()["error"]) == (409, "unsafe expect_regex: may take too long")
    group = client.post("/api/fanout/groups", json={"name": "g", "worker_ids": ["s1"], "error_pattern": SLOW})
    assert (group.status_code, group.json()["error"]) == (400, "unsafe expect_regex: may take too long")
