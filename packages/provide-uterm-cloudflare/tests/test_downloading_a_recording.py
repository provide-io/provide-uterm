#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A downloaded recording is all of it: a file does not say that something is missing."""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_js_values import JsProxy
from cf_session_doubles import Edge, request, signed_in


def _session(events: int) -> Edge:
    edge = Edge()
    for n in range(events):
        edge.runtime.store.append_event("s1", "term", {"data": f"\u00e9{n}"})
    return edge


async def _download(edge: Edge) -> Any:
    path = "/api/sessions/s1/recording/download"
    answer: Any = await edge.runtime.fetch(request(path, headers=signed_in()))
    assert answer.status == 200
    return answer.body


def _numbers(text: str) -> list[int]:
    lines = [json.loads(line) for line in text.splitlines()]
    assert all(line.keys() == {"ts", "event", "data"} for line in lines)
    return [int(line["data"]["data"][1:]) for line in lines]


@pytest.mark.parametrize("events", [0, 1, 19, 20, 21, 40, 1234])
async def test_every_event_is_in_it(events: int) -> None:
    body = await _download(_session(events))
    assert _numbers(body.text()) == list(range(events))
    assert not JsProxy.alive


@pytest.mark.parametrize("events", [0, 25])
async def test_it_ends_where_it_was_when_it_was_asked_for(events: int) -> None:
    edge = _session(events)
    body = await _download(edge)
    for n in range(events, events + 35):
        edge.runtime.store.append_event("s1", "term", {"data": f"\u00e9{n}"})
    assert _numbers(body.text()) == list(range(events))


async def test_who_gives_up_leaves_nothing_behind() -> None:
    body = await _download(_session(100))
    body.read()
    assert JsProxy.alive
    body.cancel()
    assert not JsProxy.alive
