#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A screen held for a browser that is still starting up is redacted for it.

The live broadcast and the initial snapshot both apply the output policy. The
frame held in between is the same screen, so it is held to the same policy when
it is released.
"""

from __future__ import annotations

from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server.bridge.browser_outbox import MAX_WAITING_CHARS
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.ext import RedactionRule
from provide.uterm.server.bridge.hub.refusals import OutputPolicyUnavailableError

_SECRET = "sk_live_SECRET"  # pragma: allowlist secret
_SNAPSHOT: dict[str, Any] = {
    "type": "snapshot",
    "screen": f"key {_SECRET}",
    "raw_tail": _SECRET,
    "prompt_detected": {"matched": _SECRET},
    "ts": 1.0,
}
_HTTP_REQ: dict[str, Any] = {"type": "http_req", "id": "r1", "url": f"/{_SECRET}", "_channel": "http"}


class _ViewerPolicy:
    """Redacts for viewers and leaves everybody else's screen alone."""

    def __init__(self) -> None:
        self.asked: list[tuple[str, str | None]] = []
        self.actions: list[str] = []

    async def get_redaction_rules(self, context: Any) -> list[RedactionRule]:
        self.asked.append((context.worker_id, context.role))
        self.actions.append(context.action)
        return [RedactionRule(pattern=r"sk_live_\w+", replacement="[X]")] if context.role == "viewer" else []


def _frames(ws: AsyncMock) -> list[dict[str, Any]]:
    decoder = ControlFrameDecoder()
    return [event.control for call in ws.send_text.call_args_list for event in decoder.feed(call.args[0])]


async def _released(gate: Any, role: str, *frames: dict[str, Any]) -> list[dict[str, Any]]:
    hub = TermHub(output_policy_gate=gate)
    await hub.register_worker("w", AsyncMock())
    browser = AsyncMock()
    browser.state.uterm_principal = None
    await hub.register_browser("w", browser, role, defer_broadcast=True)
    for frame in frames:
        await hub.broadcast("w", dict(frame))
    await hub.activate_browser_broadcasts("w", browser)
    return _frames(browser)


async def test_a_held_snapshot_is_redacted_for_the_browser_it_was_held_for() -> None:
    gate = _ViewerPolicy()
    frames = await _released(gate, "viewer", _SNAPSHOT)
    assert frames == [{**_SNAPSHOT, "screen": "key [X]", "raw_tail": "[X]", "prompt_detected": {"matched": "[X]"}}]
    assert gate.asked == [("w", "viewer")]


async def test_a_held_snapshot_is_whole_for_a_role_the_policy_leaves_alone() -> None:
    assert await _released(_ViewerPolicy(), "admin", _SNAPSHOT) == [_SNAPSHOT]


async def test_a_held_snapshot_is_whole_without_a_policy() -> None:
    assert await _released(None, "viewer", _SNAPSHOT) == [_SNAPSHOT]


async def test_a_held_frame_that_is_not_a_screen_asks_the_policy_nothing() -> None:
    gate = _ViewerPolicy()
    assert await _released(gate, "viewer", _HTTP_REQ) == [_HTTP_REQ]
    assert gate.asked == []


async def test_held_output_is_redacted_and_the_policy_asked_once() -> None:
    gate = _ViewerPolicy()
    hub = TermHub(output_policy_gate=gate)
    await hub.register_worker("w", AsyncMock())
    browser = AsyncMock()
    browser.state.uterm_principal = None
    await hub.register_browser("w", browser, "viewer", defer_broadcast=True)
    await hub.broadcast("w", {"type": "term", "data": f"one {_SECRET} "})
    await hub.broadcast("w", {"type": "term", "data": f"two {_SECRET}"})
    await hub.activate_browser_broadcasts("w", browser)
    assert "".join(call.args[0] for call in browser.send_text.call_args_list) == "one [X] two [X]"
    assert gate.asked == [("w", "viewer")]
    assert gate.actions == ["output"]


async def test_the_screen_for_dropped_output_is_redacted() -> None:
    hub = TermHub(output_policy_gate=_ViewerPolicy())
    await hub.register_worker("w", AsyncMock())
    browser = AsyncMock()
    browser.state.uterm_principal = None
    await hub.register_browser("w", browser, "viewer", defer_broadcast=True)
    hub.registry.get("w").last_snapshot = {"screen": f"key {_SECRET}"}
    await hub.broadcast("w", {"type": "term", "data": "x" * (MAX_WAITING_CHARS + 1)})
    await hub.activate_browser_broadcasts("w", browser)
    assert _frames(browser) == [{"type": "snapshot", "screen": "key [X]"}]


async def test_a_policy_that_fails_releases_nothing() -> None:
    gate = AsyncMock()
    gate.get_redaction_rules.side_effect = RuntimeError("policy down")
    hub = TermHub(output_policy_gate=gate)
    await hub.register_worker("w", AsyncMock())
    browser = AsyncMock()
    await hub.register_browser("w", browser, "viewer", defer_broadcast=True)
    await hub.broadcast("w", dict(_SNAPSHOT))
    with pytest.raises(OutputPolicyUnavailableError):
        await hub.activate_browser_broadcasts("w", browser)
    browser.send_text.assert_not_called()
