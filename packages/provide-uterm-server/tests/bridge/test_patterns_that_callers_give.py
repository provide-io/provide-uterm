#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A pattern that somebody gives does not keep the server busy.

The search runs in the event loop, where nothing can stop it and nothing else
goes on meanwhile. To watch a session is enough to give one.
"""

from __future__ import annotations

import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server import app as server_app
from provide.uterm.server._patterns import CostlyPatternError, compile_bounded
from provide.uterm.server.config import config_from_mapping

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
    "(a|b)+",
    "a{10000}",
    "a{0,99}a{0,99}",
    "a?" * 13,
    "",
]
COSTLY = [
    "(a+)+$",
    "(a|a)+$",
    "(a|aa)*b",
    "(a|a)" * 26,
    "a?" * 14,
    "a{0,99}a{0,100}",
    "a{10001}",
    "[^x]*[^x]*[^x]*x",
    ".*.*.*b",
    "(?=(a+))+b",
    "((a?){9}){9}b",
    "(?:(?:){60000}){60000}",
    "(?:a{1,900}){1,9}b",
    "(a+)*?b",
    "(a+)(?(1)b*|c)",
]
NO_REGEX = ["(", "[a", "a{2,1}", "*", "a{99999999999999999999}", "(" * 128]
SLOW = "(a|a)" * 26


@pytest.mark.parametrize("pattern", FINE)
def test_a_pattern_with_little_to_try_is_taken_and_takes_no_time(pattern: str) -> None:
    compiled = compile_bounded(pattern, 256)
    assert compiled.pattern == pattern
    began = time.monotonic()
    for screen in ("a" * 8192, "user" * 2048, " " * 8192, "0" * 8192):
        compiled.search(screen)
    assert time.monotonic() - began < 5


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
    group = client.post("/api/fanout/groups", json={"worker_ids": ["s1"], "error_pattern": SLOW})
    assert (group.status_code, group.json()["error"]) == (400, "unsafe expect_regex: may take too long")
