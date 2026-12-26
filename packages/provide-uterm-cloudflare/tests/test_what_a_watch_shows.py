#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who watches a session wants to know what is happening, not how it began."""

from __future__ import annotations

from typing import Any
from urllib.parse import urlencode

import pytest
from cf_session_doubles import Edge, signed_in


def _session(*events: tuple[str, dict[str, Any]]) -> Edge:
    edge = Edge()
    for kind, data in events:
        edge.runtime.store.append_event("s1", kind, data)
    return edge


async def _watch(edge: Edge, **query: Any) -> list[int]:
    path = f"/api/sessions/s1/events/watch?{urlencode(query)}"
    status, answer = await edge.ask(path, headers=signed_in())
    assert (status, answer["dropped_count"], answer["timed_out"]) == (200, 0, False)
    return [event["seq"] for event in answer["events"]]


async def test_the_newest_events_in_the_order_they_happened() -> None:
    edge = _session(*[("term", {"data": str(n)}) for n in range(300)])
    assert await _watch(edge, max_events=3) == [298, 299, 300]
    assert await _watch(edge) == list(range(251, 301))
    assert await _watch(edge, max_events=200) == list(range(101, 301))


@pytest.mark.parametrize("many", [0, 1, 49, 50, 51, 100])
async def test_all_there_are_if_they_are_few(many: int) -> None:
    edge = _session(*[("term", {}) for _ in range(many)])
    assert await _watch(edge, max_events=200) == list(range(1, many + 1))


async def test_the_newest_of_the_kinds_that_are_wanted_however_long_ago() -> None:
    edge = _session(("snapshot", {}), ("exit", {}), ("snapshot", {}), *[("term", {}) for _ in range(120)])
    assert await _watch(edge, event_types="snapshot,exit", max_events=2) == [2, 3]


async def test_a_pattern_is_looked_for_on_the_screen_only() -> None:
    edge = _session(
        ("snapshot", {"screen": "Login: "}),
        ("snapshot", {"screen": "$ ", "prompt_detected": {"prompt_id": "Login"}}),
        ("term", {"data": "Login: "}),
        ("snapshot", {"screen": "x" * 8192 + "Login: "}),
        ("Login", {}),
    )
    assert await _watch(edge, pattern="Login") == [1]


async def test_events_that_are_kept_no_longer_are_not_missed() -> None:
    edge = _session()
    edge.runtime.store._max_events = 100
    for _ in range(170):
        edge.runtime.store.append_event("s1", "term", {})
    assert await _watch(edge, max_events=200) == list(range(71, 171))
