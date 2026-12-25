#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A snapshot says more than the text of the screen.

Where the cursor is and how large the screen is, which a page needs to paint
it, and which prompt it shows, which whoever types waits for.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, signed_in

SCREEN = {
    "type": "snapshot",
    "screen": "login:",
    "ts": 5.0,
    "cursor": {"x": 6, "y": 0},
    "cols": 120,
    "rows": 40,
    "prompt_detected": {"prompt_id": "login"},
}


async def _snapshot(edge: Edge) -> dict[str, Any]:
    return (await edge.ask("/api/sessions/s1/snapshot", headers=signed_in()))[1]


async def test_all_of_it_reaches_who_watches() -> None:
    edge = Edge()
    worker, browser = await edge.worker(), await edge.browser()
    browser.take()
    await edge.say(worker, {**SCREEN, "made_up": True})
    assert browser.take() == [SCREEN]


async def test_and_whoever_asks_also_after_a_wake() -> None:
    edge = Edge()
    await edge.say(await edge.worker(), SCREEN)
    for _ in range(2):
        said = await _snapshot(edge)
        assert (said["snapshot"], said["prompt_id"]) == (SCREEN, "login")
        edge.wake()


async def test_and_whoever_comes_later() -> None:
    edge = Edge()
    await edge.say(await edge.worker(), SCREEN)
    assert SCREEN in (await edge.browser()).take()


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("cursor", [6, 0]),
        ("prompt_detected", "login"),
        ("prompt_detected", None),
        ("cols", "120"),
        ("cols", 0),
        ("rows", 1.5),
        ("rows", True),
    ],
)
async def test_what_makes_no_sense_is_left_out(field: str, value: object) -> None:
    edge = Edge()
    await edge.say(await edge.worker(), {**SCREEN, field: value})
    assert (await _snapshot(edge))["snapshot"] == {key: said for key, said in SCREEN.items() if key != field}
