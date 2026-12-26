#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""DeckMux is opt-in for a defined session, including one made by an API call."""

from __future__ import annotations

import pytest

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.config_schema import RecordingConfig, SessionDefinition
from provide.uterm.server.registry import SessionRegistry, SessionValidationError


@pytest.fixture
def hosted(unused_tcp_port: int) -> SessionRegistry:
    return SessionRegistry(
        [], hub=TermHub(), public_base_url=f"http://127.0.0.1:{unused_tcp_port}", recording=RecordingConfig()
    )


async def test_creation(hosted: SessionRegistry) -> None:
    ordinary = SessionDefinition(session_id="one")
    assert not ordinary.presence and ordinary.keystroke_replay_confirm
    options = {
        "presence": True,
        "auto_transfer_idle_s": 12,
        "keystroke_queue": "replay",
        "keystroke_replay_confirm": False,
    }
    await hosted.create_session({"session_id": "two", "connector_type": "pty", **options})
    created = hosted.definition("two")
    assert created is not None
    assert created.model_dump(include=set(options)) == options


@pytest.mark.parametrize(
    ("key", "value"),
    [
        ("presence", "yes"),
        ("auto_transfer_idle_s", -1),
        ("keystroke_queue", "anything"),
        ("keystroke_replay_confirm", "no"),
    ],
)
async def test_creation_refuses_bad_settings(hosted: SessionRegistry, key: str, value: object) -> None:
    with pytest.raises(SessionValidationError, match=key):
        await hosted.create_session({"session_id": "bad", "connector_type": "pty", key: value})


@pytest.mark.parametrize("lost", [False, True])
@pytest.mark.parametrize(("queue", "private"), [("display", "ls↵"), ("replay", "ls\r")])
async def test_only_the_sender_gets_the_queue(
    queue: str, private: str, lost: bool, monkeypatch: pytest.MonkeyPatch
) -> None:
    from types import SimpleNamespace
    from unittest.mock import AsyncMock

    from provide.uterm.server import hosted_presence

    now = 100.0
    monkeypatch.setattr(hosted_presence, "clock", lambda: now)
    hub = TermHub()
    owner, waiter, other, viewer = [AsyncMock() for _ in range(4)]
    session = SessionDefinition.model_validate({"session_id": "w", "presence": True, "keystroke_queue": queue})
    service = hosted_presence.HostedPresence(hub, lambda _name: session)
    for ws in [owner, waiter, other, viewer]:
        role = "viewer" if ws == viewer else "admin"
        await hub.register_browser("w", ws, role)
        sync = await service.on_browser_connect("w", ws, role)
        assert sync and sync["config"]["keystroke_replay_confirm"]
    messages = []

    async def record(_name: str, frame: dict, *, only: frozenset | None = None, **_other: object) -> None:
        messages.append((frame, only))
        if lost and frame.get("reason") == "auto_idle" and waiter not in (only or ()):
            service.presence_stores["w"].remove(frame["to_user_id"])

    monkeypatch.setattr(hub, "router", SimpleNamespace(broadcast=record))
    await service.handle_message("w", owner, {"type": "control_request"})
    await service.handle_message("w", viewer, {"type": "queued_input", "keys": "blocked"})
    await service.handle_message("w", waiter, {"type": "queued_input", "keys": "ls\r"})
    await service.handle_message("w", other, {"type": "control_request"})
    assert messages[-1][0]["queued_keys"] == "ls↵" and messages[-1][1] == {waiter}
    now += 20
    await service.tick("w")
    assert messages[-1][0]["type"] == "auto_transfer_warning" and messages[-1][1] == {owner}
    now += 1
    service.activity("w", owner)
    now += 10
    await service.tick("w")
    assert len(messages) == 3
    now += 20
    await service.tick("w")
    expected = [("", {owner, other, viewer})]
    if not lost:
        expected.append((private, {waiter}))
    assert [(frame["queued_keys"], who) for frame, who in messages[3:]] == expected
    for ws in [owner, waiter, other, viewer]:
        await service.on_browser_disconnect("w", ws)
