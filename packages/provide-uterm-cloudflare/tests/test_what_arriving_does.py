#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a socket is told when it arrives, and what everybody else is.

workerd calls nothing when a socket of a Durable Object opens, so that all of it
has to be done while the upgrade is answered.
"""

from __future__ import annotations

from typing import Any

from cf_session_doubles import Edge, Registry, for_everybody

SNAPSHOT = {"type": "snapshot", "screen": "the screen", "ts": 1.0}


async def test_a_browser_is_told_where_things_stand() -> None:
    edge = Edge()
    worker = await edge.worker()
    await edge.say(worker, SNAPSHOT)
    browser = await edge.browser()
    hello, state, snapshot = browser.take()
    assert (hello["type"], hello["worker_online"], hello["role"]) == ("hello", True, "admin")
    assert (state["type"], state["hijacked"], state["owner"]) == ("hijack_state", False, None)
    assert (snapshot["type"], snapshot["screen"]) == ("snapshot", "the screen")


async def test_a_browser_that_finds_a_hijack_is_told_so() -> None:
    edge = Edge()
    await edge.worker()
    await edge.say(await edge.browser(), {"type": "hijack_request"})
    assert [frame["owner"] for frame in (await edge.browser()).take() if frame["type"] == "hijack_state"] == ["other"]


async def test_a_raw_socket_is_shown_the_screen() -> None:
    edge = Edge()
    assert (await edge.raw()).sent == []
    await edge.say(await edge.worker(), SNAPSHOT)
    assert (await edge.raw()).sent == ["the screen"]


async def test_everybody_hears_of_a_worker() -> None:
    edge = Edge(registry=for_everybody())
    browser, raw = await edge.browser(), await edge.raw()
    browser.take()
    await edge.worker()
    assert [frame["type"] for frame in browser.take()] == ["worker_connected"]
    assert raw.sent == ["\r\n[worker connected]\r\n"]
    entry = edge.registry.entry("s1")
    assert entry is not None and (entry["connected"], entry["lifecycle_state"]) == (True, "running")
    status, session = await edge.ask("/api/sessions/s1", headers={"Authorization": _admin()})
    assert (status, session["lifecycle_state"]) == (200, "running")


def _admin() -> str:
    from cf_session_doubles import signed_in

    return signed_in("admin")["Authorization"]


async def test_a_shell_of_the_edge_greets_its_first_browser() -> None:
    edge = Edge("ushell-1", Registry())
    first: list[dict[str, Any]] = (await edge.browser()).take()
    assert first[0]["worker_online"] is True
    assert "worker_connected" in [frame["type"] for frame in first]
    assert any("ushell" in str(frame.get("data", "")) for frame in first)
    assert "worker_connected" not in [frame["type"] for frame in (await edge.browser()).take()]
