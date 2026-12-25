#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A presence number JSON cannot carry is refused before anybody is told it.

``1e400`` is legal JSON that decodes to infinity, and infinity encodes to the
bare word ``Infinity``, which is not JSON: one browser could break the decoder
of every other one watching.
"""

from __future__ import annotations

import json
from typing import Any

import pytest

from provide.uterm.deckmux import _service
from provide.uterm.deckmux._presence import PresenceStore

_FIELDS = ("scroll_line", "scroll_range", "total_lines", "selection", "pin", "typing", "cols", "rows")


class _Hub:
    def __init__(self) -> None:
        self.sent: list[dict[str, Any]] = []

    async def broadcast(self, _worker_id: str, msg: dict[str, Any]) -> None:
        self.sent.append(msg)


class _Browser:
    pass


@pytest.mark.parametrize("field", _FIELDS)
@pytest.mark.parametrize("value", ["1e400", "-1e400", "[1, 1e400]", '{"a": {"b": [1e400]}}'])
async def test_a_number_that_is_not_finite_changes_nothing_and_tells_nobody(field: str, value: str) -> None:
    hub = _Hub()
    service = _service.DeckMuxPresence(hub)
    browser = _Browser()
    await service.on_browser_connect("w1", browser, "operator")
    before = service.get_presence_store("w1").get_all()[0].to_dict()

    update = json.loads(f'{{"type": "presence_update", "scroll_line": 9, "{field}": {value}}}')
    await service.handle_message("w1", browser, update)

    assert hub.sent == []
    assert service.get_presence_store("w1").get_all()[0].to_dict() == before


def test_the_store_names_the_field_it_refused() -> None:
    store = PresenceStore()
    store.add("u1", "Ada", "#fff", "viewer")
    with pytest.raises(ValueError, match="^invalid presence cols: not a JSON number$"):
        store.update("u1", rows=24, cols=float("nan"))


async def test_ordinary_numbers_are_still_told() -> None:
    hub = _Hub()
    service = _service.DeckMuxPresence(hub)
    browser = _Browser()
    await service.on_browser_connect("w1", browser, "operator")
    await service.handle_message(
        "w1", browser, {"type": "presence_update", "scroll_line": 3.5, "scroll_range": [1, 2], "pin": {"line": 1e22}}
    )
    assert [(m["scroll_line"], m["scroll_range"], m["pin"]) for m in hub.sent] == [(3.5, [1, 2], {"line": 1e22})]
