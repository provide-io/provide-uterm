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
def hosted() -> SessionRegistry:
    return SessionRegistry([], hub=TermHub(), public_base_url="http://127.0.0.1:9", recording=RecordingConfig())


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
