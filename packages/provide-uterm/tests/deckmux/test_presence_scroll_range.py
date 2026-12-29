#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A ``scroll_range`` that is not a sequence is refused before it is stored.

Stored, it made every later serialisation of that user raise: the update that
carried it, each update after it, and the sync every new viewer is sent.
"""

from __future__ import annotations

from typing import Any

import pytest

from provide.uterm.deckmux import _service
from provide.uterm.deckmux._presence import PresenceStore


class _Hub:
    def __init__(self) -> None:
        self.sent: list[dict[str, Any]] = []

    async def broadcast(self, _worker_id: str, msg: dict[str, Any]) -> None:
        self.sent.append(msg)


class _Browser:
    pass


@pytest.mark.parametrize("value", [None, 5, 1.5, True])
async def test_the_update_is_dropped_whole_and_the_user_still_serialises(value: Any) -> None:
    hub = _Hub()
    service = _service.DeckMuxPresence(hub)
    browser = _Browser()
    await service.on_browser_connect("w1", browser, "operator")
    store = service.get_presence_store("w1")
    before = store.get_all()[0].to_dict()

    await service.handle_message("w1", browser, {"type": "presence_update", "scroll_line": 9, "scroll_range": value})

    assert hub.sent == []
    assert store.get_all()[0].to_dict() == before
    await service.handle_message("w1", browser, {"type": "presence_update", "scroll_line": 10})
    assert [m["scroll_line"] for m in hub.sent] == [10]


def test_the_store_names_the_field_it_refused() -> None:
    store = PresenceStore()
    store.add("u1", "Ada", "#fff", "viewer")
    with pytest.raises(ValueError, match="^invalid presence scroll_range: must be a list$"):
        store.update("u1", scroll_range=5)


@pytest.mark.parametrize("value", [[1, 2], (3, 4), []])
def test_a_sequence_is_stored(value: Any) -> None:
    store = PresenceStore()
    store.add("u1", "Ada", "#fff", "viewer")
    user = store.update("u1", scroll_range=value)
    assert user is not None
    assert user.to_dict()["scroll_range"] == list(value)
