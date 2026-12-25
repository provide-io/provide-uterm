#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for provide.uterm.shell._commands — cast command."""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any

from provide.uterm.shell.commands import AnimatedResult, CommandDispatcher

if TYPE_CHECKING:
    from .web import Web

# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def make_dispatcher(ctx: dict[str, Any] | None = None) -> CommandDispatcher:
    return CommandDispatcher(ctx or {})


def first_data(frames: list[str]) -> str:
    return frames[0]


def _make_cast_text(events: list[tuple[float, str]], version: int = 2) -> str:
    """Build a minimal asciicast v2 text string."""
    header = json.dumps({"version": version, "width": 80, "height": 24})
    lines = [header]
    for ts, data in events:
        lines.append(json.dumps([ts, "o", data]))
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------


async def test_cast_no_args():
    d = make_dispatcher()
    result = await d.dispatch("cast")
    assert isinstance(result, list)
    assert "usage:" in first_data(result)


async def test_cast_in_help():
    d = make_dispatcher()
    result = await d.dispatch("help")
    assert isinstance(result, list)
    assert "cast" in first_data(result)


async def test_cast_help_detail():
    d = make_dispatcher()
    result = await d.dispatch("help cast")
    assert isinstance(result, list)
    assert "--fps" in first_data(result)


async def test_cast_unknown_flag():
    d = make_dispatcher()
    result = await d.dispatch("cast --bogus https://example.com/demo.cast")
    assert isinstance(result, list)
    assert "unknown flag" in first_data(result)


async def test_cast_bad_url_scheme():
    d = make_dispatcher()
    result = await d.dispatch("cast ftp://example.com/demo.cast")
    assert isinstance(result, list)
    assert "unsupported URL scheme" in first_data(result)


async def test_cast_http_success(web: Web):
    cast_text = _make_cast_text([(0.0, "hi\r\n"), (1.0, "bye\r\n")])
    d = make_dispatcher()
    url = web.page("/file", cast_text.encode())
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, AnimatedResult)
    assert len(result.frames) > 1


async def test_cast_empty_file(web: Web):
    d = make_dispatcher()
    url = web.page("/file", b"")
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, list)
    assert "empty cast file" in first_data(result)


async def test_cast_invalid_header_json(web: Web):
    d = make_dispatcher()
    url = web.page("/file", b"NOT JSON\n[0.0,'o','hi']")
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, list)
    assert "invalid cast header" in first_data(result)


async def test_cast_wrong_version(web: Web):
    cast_text = json.dumps({"version": 1, "width": 80, "height": 24}) + "\n"
    d = make_dispatcher()
    url = web.page("/file", cast_text.encode())
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, list)
    assert "unsupported asciicast version" in first_data(result)


async def test_cast_no_output_events(web: Web):
    # Only header, no events
    cast_text = json.dumps({"version": 2, "width": 80, "height": 24}) + "\n"
    # Add a non-"o" event (stdin)
    cast_text += json.dumps([0.5, "i", "keystroke"]) + "\n"
    d = make_dispatcher()
    url = web.page("/file", cast_text.encode())
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, list)
    assert "no output events" in first_data(result)


async def test_cast_only_empty_buckets(web: Web):
    """All events at t=0 → frame list stays at just the clear-screen → no displayable output."""
    # Only malformed events, so every one of them is skipped
    header = json.dumps({"version": 2, "width": 80, "height": 24})
    cast_text = header + "\n" + "INVALID_JSON\n"
    d = make_dispatcher()
    url = web.page("/file", cast_text.encode())
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, list)
    assert "no output events" in first_data(result)


async def test_cast_loop_flag(web: Web):
    cast_text = _make_cast_text([(0.0, "hello\r\n"), (0.5, "world\r\n")])
    url = web.page("/file", cast_text.encode())
    d = make_dispatcher()
    result = await d.dispatch(f"cast --loop {url}")
    assert isinstance(result, AnimatedResult)
    assert result.loop is True


async def test_cast_fps_flag(web: Web):
    cast_text = _make_cast_text([(0.0, "hello\r\n"), (2.0, "world\r\n")])
    url = web.page("/file", cast_text.encode())
    d = make_dispatcher()
    result = await d.dispatch(f"cast --fps 5 {url}")
    assert isinstance(result, AnimatedResult)
    assert result.fps == 5.0


async def test_cast_skips_malformed_event_lines(web: Web):
    """Lines that aren't valid JSON or aren't lists are silently skipped."""
    header = json.dumps({"version": 2, "width": 80, "height": 24})
    lines = [
        header,
        "BROKEN",
        json.dumps([0.0, "o", "good output\r\n"]),
        '{"not": "a list"}',
        json.dumps([1.0, "o", "more output\r\n"]),
    ]
    cast_text = "\n".join(lines)
    url = web.page("/file", cast_text.encode())
    d = make_dispatcher()
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, AnimatedResult)
    assert any("good output" in f for f in result.frames)


async def test_cast_empty_leading_buckets(web: Web):
    """Events at a non-zero timestamp produce empty leading frame buckets (line 582→581 branch)."""
    # First event at t=2.0 means ~30 empty leading buckets at 15fps
    cast_text = _make_cast_text([(2.0, "delayed output\r\n")])
    url = web.page("/file", cast_text.encode())
    d = make_dispatcher()
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, AnimatedResult)
    assert any("delayed output" in f for f in result.frames)


async def test_cast_all_empty_data_no_displayable(web: Web):
    """Events with empty string data produce no displayable frames (line 587 branch)."""
    cast_text = _make_cast_text([(0.0, ""), (0.1, "")])
    url = web.page("/file", cast_text.encode())
    d = make_dispatcher()
    result = await d.dispatch(f"cast {url}")
    assert isinstance(result, list)
    assert "no displayable output" in first_data(result)
