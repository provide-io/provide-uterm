#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``SECURITY_USHELL_BLOCK_PRIVATE_ADDRESSES``: what ``fetch``, ``render`` and ``cast`` may ask.

A Worker cannot resolve a name. So it is where the hosted server is that sends
its requests through a proxy, and has to answer as in those rows of its corpus.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import Edge

from provide.uterm.shell import _http

SETTING = "SECURITY_USHELL_BLOCK_PRIVATE_ADDRESSES"
CORPUS = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "ushellegress_golden.json").read_text("utf-8")
)
REFUSAL = "the address is internal or cannot be found (security.ushell_block_private_addresses)"
ROWS = [
    row
    for row in CORPUS["rows"]
    # But for those where the hosted server found out itself where a name leads.
    if row["proxy"] or REFUSAL not in row["output"] or ".example" not in row["line"]
]


@pytest.fixture
def asked(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """The URLs that a request went out to."""
    urls: list[str] = []

    async def web(_method: str, url: str, _body: Any, max_bytes: int, _timeout_s: float) -> _http.Answer:
        urls.append(url)
        page = CORPUS["pages"].get(url, {"status": 404, "body": "nothing here", "location": None})
        return _http.Answer(page["status"], page["body"].encode()[:max_bytes], location=page["location"])

    monkeypatch.setattr(_http, "_send", web)
    return urls


async def _typed(line: str, **settings: str) -> str:
    edge = Edge("ushell-1", **settings)
    browser = await edge.browser()
    browser.take()
    await edge.say(browser, {"type": "input", "data": f"{line}\r"})
    return "".join(str(frame.get("data", "")) for frame in browser.take())


@pytest.mark.parametrize("row", ROWS, ids=lambda row: row["name"])
async def test_it_answers_as_the_hosted_server(row: dict[str, Any], asked: list[str]) -> None:
    settings = {} if row["block"] is None else {SETTING: str(row["block"]).lower()}
    typed = await _typed(row["line"], **settings)
    if row["name"] != "a recording":  # which nobody plays here
        assert typed.endswith(row["output"])
    if row["dialled"] is not None:
        assert asked == [request["url"] for request in row["dialled"]]


async def test_a_redirect_is_looked_at_too(asked: list[str]) -> None:
    assert REFUSAL in await _typed("fetch http://web.example/meta", **{SETTING: "1"})
    assert asked == ["http://web.example/meta"]


@pytest.mark.parametrize("command", ["cast", "render"])
@pytest.mark.parametrize("url", ["http://10.0.0.5/", "https://intranet/", "http://[::ffff:169.254.169.254]/"])
async def test_every_command_that_asks_is_held_to_it(command: str, url: str, asked: list[str]) -> None:
    assert f"cannot fetch: {REFUSAL}" in await _typed(f"{command} {url}", **{SETTING: "on"})
    assert asked == []


async def test_a_refusal_ends_nothing(asked: list[str]) -> None:
    edge = Edge("ushell-1", **{SETTING: "true"})
    browser = await edge.browser()
    for line in ("fetch http://127.0.0.1/", "fetch http://web.example/"):
        await edge.say(browser, {"type": "input", "data": f"{line}\r"})
    assert "there" in "".join(str(frame.get("data", "")) for frame in browser.take())
    assert asked == ["http://web.example/"]


@pytest.mark.parametrize("value", ["", " ", "maybe", "yess", "2", "enabled"])
@pytest.mark.parametrize("setting", [SETTING, "JWT_SERVICE_TOKEN_ADMIN", "TUNNEL_IP_BINDING", "RESUME_ENABLED"])
def test_a_word_that_is_neither_yes_nor_no_stops_the_worker(setting: str, value: str) -> None:
    """Whoever wrote it meant to say something, and off would leave a guard off without a word."""
    with pytest.raises(ValueError, match=f"^{setting} must be true or false$"):
        Edge("ushell-1", **{setting: value})
