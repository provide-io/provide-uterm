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
from typing import Any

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
async def test_a_tunnel_may_say_any_size(sized: dict[str, Any], caplog: pytest.LogCaptureFixture) -> None:
    edge = Edge()
    worker = await edge.worker()
    with caplog.at_level("DEBUG"):
        await edge.runtime.webSocketMessage(worker, b"\0\0" + json.dumps({"type": "resize", **sized}).encode())
    assert [record.getMessage() for record in caplog.records if "resize" in record.getMessage()] == [
        f"tunnel resize: {sized['cols']}x{sized['rows']} worker_id=s1"
    ]
