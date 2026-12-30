#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The registry tells which session came, went or is another's, and answers of which tenant one is."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

import provide.uterm.server.connectors.shell  # noqa: F401  its import is what makes the type known
from provide.uterm.server.capture_record import CaptureRecord
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.registry import SessionRegistry

if TYPE_CHECKING:
    from pathlib import Path


class Told:
    def __init__(self, directory: Path, **more: Any) -> None:
        self.heard: list[tuple[str, str]] = []
        self.registry = SessionRegistry(
            [
                SessionDefinition(session_id="a", connector_type="shell", owner="ann", tenant_id="acme"),
                SessionDefinition(session_id="b", connector_type="shell"),
            ],
            hub=MagicMock(force_release_hijack=AsyncMock(), set_input_mode=AsyncMock(return_value=(True, None))),
            public_base_url="http://h",
            recording=RecordingConfig(directory=directory),
            on_created=lambda session_id: self.heard.append(("created", session_id)),
            on_changed=lambda session_id: self.heard.append(("changed", session_id)),
            on_removed=lambda session_id: self.heard.append(("removed", session_id)),
            **more,
        )


async def test_that_a_session_came_and_went(tmp_path: Path) -> None:
    told = Told(tmp_path)
    await told.registry.create_session({"session_id": "c", "connector_type": "shell"})
    await told.registry.delete_session("a")
    assert told.heard == [("created", "c"), ("removed", "a")]


async def test_creation_notice_follows_release_of_the_name(tmp_path: Path) -> None:
    registry = Told(tmp_path).registry
    observed: list[tuple[str, bool]] = []

    def created(name: str) -> None:
        observed.append((name, name in registry._retiring))

    with patch.object(registry, "_on_created", created):
        await registry.create_session({"session_id": "c", "connector_type": "shell"})
    assert observed == [("c", False)]


@pytest.mark.parametrize("custom", [False, True], ids=["defaults", "explicit"])
async def test_creation_keeps_the_collaboration_settings(tmp_path: Path, custom: bool) -> None:
    registry = Told(tmp_path).registry
    options = {
        "presence": True,
        "auto_transfer_idle_s": 0,
        "keystroke_queue": "replay",
        "keystroke_replay_confirm": False,
    }
    await registry.create_session({"session_id": "c", "connector_type": "shell", **(options if custom else {})})
    definition = await registry.get_definition("c")
    assert definition is not None
    assert definition.presence is custom
    assert definition.auto_transfer_idle_s == (0 if custom else 30)
    assert definition.keystroke_queue == ("replay" if custom else "display")
    assert definition.keystroke_replay_confirm is (not custom)


async def test_that_a_session_was_restored(tmp_path: Path) -> None:
    told = Told(tmp_path, capture_state=MagicMock())
    definition = SessionDefinition(session_id="c", connector_type="shell")
    assert await told.registry.adopt_restored(CaptureRecord(definition=definition, recording_instance="i"))
    assert told.heard == [("created", "c")]


@pytest.mark.parametrize(
    ("updates", "heard"),
    [
        ({"owner": "bob"}, [("changed", "a")]),
        ({"visibility": "private"}, [("changed", "a")]),
        ({"display_name": "A"}, []),
    ],
)
async def test_that_a_session_is_anothers_or_seen_by_others(
    tmp_path: Path, updates: dict[str, Any], heard: list[tuple[str, str]]
) -> None:
    told = Told(tmp_path)
    await told.registry.update_session("a", updates, allow_owner_change=True)
    assert told.heard == heard


def test_of_which_tenant_a_session_is(tmp_path: Path) -> None:
    registry = Told(tmp_path).registry
    assert registry.tenant_of("a") == "acme"
    assert registry.tenant_of("b") is None
    assert registry.tenant_of("nobody's") is None


def test_a_runtime_is_given_the_way_out_of_a_ushell(tmp_path: Path) -> None:
    send = AsyncMock()
    with patch("provide.uterm.server.registry.HostedSessionRuntime") as runtime:
        registry = Told(tmp_path, ushell_send=send).registry
        definition = registry.definition("a")
        assert definition is not None
        registry._runtime_for(definition)
    assert runtime.call_args.kwargs["ushell_send"] is send
