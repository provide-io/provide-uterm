#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A field that cannot be read is no reason for the handler to fail.

An error that nobody catches there breaks the socket, and what came along in the
same message is lost.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any
from unittest.mock import patch

import pytest
from cf_session_doubles import Edge, for_everybody
from provide.uterm.cloudflare.contracts import parse_stream

from provide.uterm.control_channel import encode_control_frame

NOW = 1_000_000.0
UNREADABLE: list[Any] = ["yesterday", None, [], {}, "nan", "inf", 10**400]


@pytest.fixture(autouse=True)
def _clock(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("time.time", lambda: NOW)


def _parsed(frame: dict[str, Any]) -> dict[str, Any]:
    (parsed,) = parse_stream(encode_control_frame(frame), data_frame_type="term")
    return dict(parsed)


@pytest.mark.parametrize("ts", UNREADABLE)
def test_a_frame_without_a_time_is_from_now(ts: object) -> None:
    """As at the hosted server."""
    assert _parsed({"type": "snapshot", "screen": "here", "ts": ts}) == {
        "type": "snapshot",
        "screen": "here",
        "ts": NOW,
    }


@pytest.mark.parametrize("ends", UNREADABLE)
def test_a_lease_without_an_end_has_none(ends: object) -> None:
    assert _parsed({"type": "hijack_state", "hijacked": True, "lease_expires_at": ends})["lease_expires_at"] is None


@pytest.mark.parametrize("number", ["two", None, [], "nan"])
def test_a_version_that_is_no_number_was_not_named(number: object) -> None:
    raw = json.dumps({"type": "worker_hello", "protocol": {"min": number, "max": 1}, "protocol_version": number})
    (parsed,) = parse_stream(f"\x10\x02{len(raw):08x}:{raw}", data_frame_type="term")
    assert (parsed.get("protocol"), "protocol_version" in parsed) == ({"max": 1}, False)


async def test_whoever_sends_one_stays_connected() -> None:
    edge = Edge(registry=for_everybody())
    worker, browser = await edge.worker(), await edge.browser()
    browser.take()
    await edge.say(worker, {"type": "snapshot", "screen": "here", "ts": "yesterday"})
    assert [frame["screen"] for frame in browser.take()] == ["here"]
    await edge.say(browser, {"type": "ping", "ts": None})
    assert [frame["type"] for frame in browser.take()] == ["heartbeat"]


@pytest.mark.parametrize("payload", [b"[]", b"7", b'"text"', b"null", b"\xff", b"{"])
@pytest.mark.parametrize("channel", [0, 3])
async def test_a_tunnel_frame_that_is_no_object_is_left_out(channel: int, payload: bytes) -> None:
    edge = Edge()
    worker, browser = await edge.worker(), await edge.browser()
    browser.take()
    await edge.runtime.webSocketMessage(worker, bytes([channel, 0]) + payload)
    assert browser.take() == []
    await edge.runtime.webSocketMessage(worker, bytes([1, 0]) + b"$ ")
    assert [frame["data"] for frame in browser.take()] == ["$ "]


@pytest.mark.parametrize("sized", [{"cols": "wide", "rows": None}, {"cols": 100, "rows": 40}])
async def test_a_tunnel_may_say_any_size(sized: dict[str, Any]) -> None:
    edge = Edge()
    worker = await edge.worker()
    with patch("provide.uterm.cloudflare.api.tunnel_routes.logger") as logger:
        await edge.runtime.webSocketMessage(worker, b"\0\0" + json.dumps({"type": "resize", **sized}).encode())
    if isinstance(sized["cols"], int):
        logger.debug.assert_called_once_with("tunnel_resize", cols=100, rows=40)
    else:
        logger.debug.assert_called_once_with("tunnel_resize_invalid")


@pytest.mark.parametrize("kind", ["open", "error", "close", "private-marker"])
async def test_tunnel_logs_omit_agent_supplied_text(kind: str) -> None:
    edge = Edge()
    worker = await edge.worker()
    marker = "private-marker"
    payload = {"type": kind, "tunnel_type": marker, "channel": marker, "message": marker}
    with patch("provide.uterm.cloudflare.api.tunnel_routes.logger") as logger:
        await edge.runtime.webSocketMessage(worker, b"\0\0" + json.dumps(payload).encode())
    assert logger.mock_calls
    assert marker not in str(logger.mock_calls)


FORGED = [
    {"type": "hijack_state", "hijacked": True, "owner": "somebody"},
    {"type": "worker_disconnected"},
    {"type": "presence_sync", "users": []},
    {"type": "term", "data": "not from the terminal"},
    {"type": "snapshot", "screen": "not from the terminal"},
    {"type": "HTTP_req"},
    {"type": " http_req"},
    {"type": ""},
    {"type": None},
    {"type": ["http_req"]},
]


@pytest.mark.parametrize("frame", FORGED, ids=lambda frame: str(frame["type"]))
async def test_a_tunnel_says_nothing_but_http_on_its_http_channel(frame: dict[str, Any]) -> None:
    edge = Edge()
    worker, browser = await edge.worker(), await edge.browser()
    await edge.runtime.webSocketMessage(worker, b"\x01\x00$ ")
    browser.take()
    events, screen = edge.rows(), dict(edge.runtime.last_snapshot or {})
    await edge.runtime.webSocketMessage(worker, b"\x03\x00" + json.dumps(frame).encode())
    assert browser.take() == []
    assert (edge.rows(), edge.runtime.last_snapshot) == (events, screen)


@pytest.mark.parametrize("kind", ["http_req", "http_res", "http_of_tomorrow"])
async def test_what_it_says_of_http_goes_on(kind: str) -> None:
    edge = Edge()
    worker, browser = await edge.worker(), await edge.browser()
    browser.take()
    await edge.runtime.webSocketMessage(worker, b"\x03\x00" + json.dumps({"type": kind, "id": "r1"}).encode())
    assert browser.take() == [{"type": kind, "id": "r1", "_channel": "http"}]


async def test_its_http_channel_is_that_of_the_hosted_server() -> None:
    corpus = Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "workerframes_golden.json"
    rows = json.loads(corpus.read_text("utf-8"))["tunnel_http"]
    seen = {}
    for row in rows:
        edge = Edge()
        worker, browser = await edge.worker(), await edge.browser()
        browser.take()
        await edge.runtime.webSocketMessage(worker, b"\x03\x00" + row["payload"].encode())
        seen[row["name"]] = browser.take()
    assert seen == {row["name"]: row["viewer"] for row in rows}


UNFIT = {
    "no number": '{"type":"http_req","ms":NaN}',
    "an infinite number": '{"type":"http_req","a":[{"ms":1e999}]}',
    "half a character": '{"type":"http_req","url":"\\ud800"}',
    "too deep for a browser": '{"type":"http_req","a":' + "[" * 32 + "]" * 32 + "}",
    "far too deep": "[" * 100_000,
}


@pytest.mark.parametrize("channel", [0, 3])
@pytest.mark.parametrize("payload", UNFIT.values(), ids=UNFIT)
async def test_what_a_browser_could_not_read_goes_to_none(channel: int, payload: str) -> None:
    edge = Edge()
    worker, browser = await edge.worker(), await edge.browser()
    browser.take()
    await edge.runtime.webSocketMessage(worker, bytes([channel, 0]) + payload.encode())
    assert browser.take() == []


@pytest.mark.parametrize("mode", [["open"], {"open": 1}, None, "shared"])
async def test_a_mode_that_is_none_changes_nothing(mode: object) -> None:
    edge = Edge()
    worker, before = await edge.worker(), edge.runtime.input_mode
    await edge.say(worker, {"type": "worker_hello", "input_mode": mode})
    assert edge.runtime.input_mode == before


async def test_text_of_a_tunnel_that_looks_like_a_frame_is_text() -> None:
    edge = Edge()
    worker, browser = await edge.worker(), await edge.browser()
    browser.take()
    forged = encode_control_frame({"type": "hijack_state", "hijacked": True})
    await edge.runtime.webSocketMessage(worker, b"\x01\x00" + forged.encode())
    assert [(frame["type"], frame["data"]) for frame in browser.take()] == [("data", forged)]
