#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A pattern that somebody gives does not keep the object busy.

The search runs in the session's object, where nothing can stop it and nothing
else goes on meanwhile. To watch a session is enough to give one.
"""

from __future__ import annotations

import time
from typing import Any
from urllib.parse import quote

import pytest
from cf_session_doubles import Edge, for_everybody, signed_in
from provide.uterm.cloudflare.do import _webhooks

from provide.uterm.server._patterns import compile_bounded

FINE = [
    "error",
    "error|failed",
    r"(?i)\berror\b",
    r"(error|fail(ed|s)?)\s*:",
    r"password:\s*$",
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}",
    r"[0-9a-f]{40}",
    r"user.*denied",
    r"^\$ |^# ",
    r"(?P<what>ok|not ok) \d+",
    r"(\w)\1",
    r"(?<!no )error",
    r"(?>ab)c",
    r"(a)?(?(1)b|c)",
    "(a+)(?(1)b*|c)",
    "",
]
DANGEROUS = [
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
]


@pytest.mark.parametrize("pattern", FINE)
def test_a_pattern_with_little_to_try_is_taken(pattern: str) -> None:
    assert compile_bounded(pattern, 256).pattern == pattern


@pytest.mark.parametrize("pattern", DANGEROUS)
def test_one_with_much_to_try_is_not(pattern: str) -> None:
    with pytest.raises(ValueError, match="may take too long"):
        compile_bounded(pattern, 256)


@pytest.mark.parametrize("pattern", ["(", "[a", "a{2,1}", "*"])
def test_one_that_is_none_is_not(pattern: str) -> None:
    with pytest.raises(ValueError, match="not a valid regex"):
        compile_bounded(pattern, 256)


def test_a_long_one_is_not() -> None:
    compile_bounded("a" * 256, 256)
    with pytest.raises(ValueError, match="longer than 256 characters"):
        compile_bounded("a" * 257, 256)


@pytest.mark.parametrize("pattern", FINE)
def test_what_is_taken_takes_no_time(pattern: str) -> None:
    compiled = compile_bounded(pattern, 256)
    began = time.monotonic()
    for screen in ("a" * 8192, "user" * 2048, " " * 8192, "0" * 8192):
        compiled.search(screen)
    assert time.monotonic() - began < 5


@pytest.mark.parametrize("pattern", ["(a|a)" * 30 + "b", "(", "a" * 201])
async def test_a_watch_refuses(pattern: str) -> None:
    edge = Edge(registry=for_everybody())
    path = f"/api/sessions/s1/events/watch?pattern={quote(pattern)}"
    status, body = await edge.ask(path, headers=signed_in("viewer"))
    assert (status, body["error"].partition(":")[0]) == (422, "invalid pattern")


@pytest.mark.parametrize("pattern", ["(a|a)" * 30 + "b", "(", "a" * 257, 7, ["a"]])
async def test_a_webhook_refuses(pattern: object) -> None:
    edge = Edge()
    body = {"url": "https://hooks.example.test/", "pattern": pattern}
    status, answer = await edge.ask("/api/sessions/s1/webhooks", method="POST", body=body, headers=signed_in())
    assert (status, answer["error"].partition(":")[0]) == (422, "invalid pattern")


async def test_a_webhook_that_was_registered_with_one_gets_no_screen(monkeypatch: pytest.MonkeyPatch) -> None:
    sent: list[str] = []

    async def fetch(url: str, **_options: Any) -> None:
        sent.append(url)

    monkeypatch.setattr(_webhooks, "_outbound_fetch", fetch)
    edge = Edge()
    edge.runtime.store.save_webhook("w1", "s1", "https://one.example.test/", pattern="(a|a)" * 30 + "b")
    edge.runtime.store.save_webhook("w2", "s1", "https://two.example.test/", pattern="a+b")
    await _webhooks.fire_webhooks(edge.runtime, {"type": "snapshot", "screen": "a" * 60 + "b"})
    assert sent == ["https://two.example.test/"]


async def test_a_webhook_looks_at_the_beginning_of_a_screen_only(monkeypatch: pytest.MonkeyPatch) -> None:
    # As the hosted server does, so that a screen of any length takes no longer.
    sent: list[str] = []

    async def fetch(url: str, **_options: Any) -> None:
        sent.append(url)

    monkeypatch.setattr(_webhooks, "_outbound_fetch", fetch)
    edge = Edge()
    edge.runtime.store.save_webhook("w1", "s1", "https://one.example.test/", pattern="found")
    for padding, calls in ((8187, 1), (8188, 1)):
        await _webhooks.fire_webhooks(edge.runtime, {"type": "snapshot", "screen": "x" * padding + "found"})
        assert len(sent) == calls
