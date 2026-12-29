#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Somebody is present for as long as one of their connections is open."""

from __future__ import annotations

import time
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.deckmux._service import DeckMuxPresence

ALICE = SimpleNamespace(subject_id="alice", tenant_id="acme", display_name="Alice")
BOB = SimpleNamespace(subject_id="bob", tenant_id="acme", display_name="Bob")


# Connections are told apart by ``id()``, which the next object takes over from one
# that is gone. A server holds on to a connection while it is open.
_BROWSERS: list[object] = []


def _browser() -> object:
    _BROWSERS.append(object())
    return _BROWSERS[-1]


@pytest.fixture
def service() -> DeckMuxPresence:
    return DeckMuxPresence(SimpleNamespace(broadcast=AsyncMock()))


def _sent(service: DeckMuxPresence) -> list[dict[str, Any]]:
    sent = [call.args[1] for call in service._hub.broadcast.await_args_list]
    service._hub.broadcast.reset_mock()
    return sent


async def test_who_only_watches_stays(service: DeckMuxPresence) -> None:
    """Half a minute without a scroll or a key took a connected browser off everybody's list."""
    await service.on_browser_connect("w1", _browser(), "viewer", ALICE)
    service.get_presence_store("w1").get("acme/alice").last_activity_at = time.time() - 3600  # type: ignore[union-attr]
    sync = await service.on_browser_connect("w1", _browser(), "viewer", BOB)
    assert sync is not None
    assert [user["user_id"] for user in sync["users"]] == ["acme/alice", "acme/bob"]


@pytest.mark.parametrize("closed_first", [0, 1])
async def test_one_of_two_tabs(service: DeckMuxPresence, closed_first: int) -> None:
    tabs = [_browser(), _browser()]
    await service.on_browser_connect("w1", _browser(), "viewer", BOB)
    for tab in tabs:
        await service.on_browser_connect("w1", tab, "operator", ALICE)
    _sent(service)
    await service.on_browser_disconnect("w1", tabs.pop(closed_first))
    assert _sent(service) == []
    assert service.get_presence_store("w1").get("acme/alice") is not None
    await service.on_browser_disconnect("w1", tabs[0])
    assert _sent(service) == [{"type": "presence_leave", "user_id": "acme/alice"}]


async def test_a_second_tab_takes_nothing_from_the_first(service: DeckMuxPresence) -> None:
    first = _browser()
    await service.on_browser_connect("w1", first, "viewer", ALICE)
    await service.handle_message("w1", first, {"type": "control_request"}, ALICE)
    await service.handle_message("w1", first, {"type": "presence_update", "scroll_line": 7}, ALICE)
    before = service.get_presence_store("w1").get("acme/alice").to_dict()  # type: ignore[union-attr]
    sync = await service.on_browser_connect("w1", _browser(), "operator", ALICE)
    assert sync is not None
    assert sync["users"] == [{**before, "role": "operator"}]
    assert before["is_owner"]


async def test_a_connection_that_never_joined_takes_nobody_away(service: DeckMuxPresence) -> None:
    await service.on_browser_connect("w1", _browser(), "viewer", ALICE)
    _sent(service)
    await service.on_browser_disconnect("w1", _browser())
    await service.on_browser_disconnect("w2", _browser())
    assert _sent(service) == []
    assert service.get_presence_store("w1").count == 1
    assert "w2" not in service.presence_stores


async def test_nothing_is_kept_when_the_last_one_leaves(service: DeckMuxPresence) -> None:
    """What was typed into the queue, too: the next one under the id is another session."""
    first, second = _browser(), _browser()
    await service.on_browser_connect("w1", first, "viewer", ALICE)
    await service.on_browser_connect("w1", second, "viewer", BOB)
    await service.handle_message("w1", first, {"type": "queued_input", "keys": "secret"}, ALICE)
    await service.on_browser_disconnect("w1", first)
    assert service.get_presence_store("w1").count == 1
    await service.on_browser_disconnect("w1", second)
    assert (service.presence_stores, service.transfer_managers, service.connections) == ({}, {}, {})


async def test_people_of_one_name_and_different_tenants_are_two(service: DeckMuxPresence) -> None:
    """An admin of the whole server who has the name of somebody in the session was that somebody."""
    root = SimpleNamespace(subject_id="alice", tenant_id=None)
    first, second = _browser(), _browser()
    await service.on_browser_connect("w1", first, "viewer", ALICE)
    sync = await service.on_browser_connect("w1", second, "admin", root)
    assert sync is not None
    # Each is shown by their name, and is known by their tenant and it.
    assert [(user["user_id"], user["name"], user["role"]) for user in sync["users"]] == [
        ("acme/alice", "Alice", "viewer"),
        ("/alice", "alice", "admin"),
    ]

    await service.handle_message("w1", first, {"type": "control_request"}, ALICE)
    await service.handle_message("w1", second, {"type": "control_request"}, root)
    owner = service.get_presence_store("w1").get_owner()
    assert owner is not None
    # It was the release of what the other one held.
    assert owner.user_id == "acme/alice"

    _sent(service)
    await service.on_browser_disconnect("w1", second)
    assert _sent(service) == [{"type": "presence_leave", "user_id": "/alice"}]
    assert service.get_presence_store("w1").get("acme/alice") is not None


async def test_joining_browser_receives_its_workers_options(
    service: DeckMuxPresence, monkeypatch: pytest.MonkeyPatch
) -> None:
    def options(_service: DeckMuxPresence, worker_id: str) -> dict[str, Any]:
        return {"auto_transfer_idle_s": 10 if worker_id == "w1" else 20, "keystroke_queue": "display"}

    monkeypatch.setattr(DeckMuxPresence, "sync_config", options)
    for worker, delay in (("w1", 10), ("w2", 20)):
        frame = await service.on_browser_connect(worker, _browser(), "viewer", ALICE)
        assert frame is not None
        assert frame["config"]["auto_transfer_idle_s"] == delay
