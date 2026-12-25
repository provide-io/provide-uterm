#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session is cleared for good, and analyzed as it is now."""

from __future__ import annotations

import asyncio
from typing import Any

import pytest
from cf_session_doubles import Edge, Socket, signed_in

SCREEN = {"type": "snapshot", "screen": "old", "ts": 5.0}


async def _ask(edge: Edge, method: str, what: str) -> tuple[int, Any]:
    return await edge.ask(f"/api/sessions/s1/{what}", method=method, headers=signed_in())


async def _screen(edge: Edge) -> object:
    return (await _ask(edge, "GET", "snapshot"))[1]["snapshot"]


async def _heard(worker: Socket) -> list[dict[str, Any]]:
    """What the worker is sent next."""
    async with asyncio.timeout(5):
        while not worker.sent:
            await asyncio.sleep(0)
    return worker.take()


@pytest.mark.parametrize("what", ["clear", "restart"])
async def test_the_old_screen_does_not_come_back(what: str) -> None:
    edge = Edge()
    await edge.say(await edge.worker(), SCREEN)
    assert await _screen(edge) == SCREEN
    assert (await _ask(edge, "POST", what))[0] == 200
    assert await _screen(edge) is None
    edge.wake()
    assert await _screen(edge) is None


async def test_a_restart_has_the_worker_come_again() -> None:
    edge = Edge()
    assert (await _ask(edge, "POST", "restart"))[0] == 200
    worker = await edge.worker()
    status, answer = await _ask(edge, "POST", "restart")
    assert (status, answer["restarted"], answer["connected"]) == (200, True, False)
    assert worker.closed == (1001, "restart requested")


async def test_the_worker_is_asked_for_another() -> None:
    edge = Edge()
    worker = await edge.worker()
    worker.take()
    await _ask(edge, "POST", "clear")
    (asked,) = worker.take()
    assert asked["type"] == "snapshot_req"
    assert asked["req_id"]


async def test_an_analysis_is_what_the_worker_answers_now(monkeypatch: pytest.MonkeyPatch) -> None:
    edge = Edge()
    worker = await edge.worker()
    worker.take()
    await edge.say(worker, {"type": "analysis", "formatted": "old"})
    asking = asyncio.create_task(_ask(edge, "POST", "analyze"))
    (asked,) = await _heard(worker)
    assert asked["type"] == "analyze_req"
    assert asked["req_id"]
    await edge.say(worker, {"type": "analysis", "formatted": "new"})
    assert await asking == (200, {"ok": True, "analysis": "new", "worker_id": "s1"})


async def test_there_is_none_if_the_worker_does_not_answer(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.cloudflare.api.http_routes._shared._MAX_PROMPT_POLL_S", 0.1)
    edge = Edge()
    await edge.say(await edge.worker(), {"type": "analysis", "formatted": "old"})
    assert await _ask(edge, "POST", "analyze") == (200, {"ok": True, "analysis": None, "worker_id": "s1"})


async def test_without_a_worker_there_is_nobody_to_ask() -> None:
    assert await _ask(Edge(), "POST", "analyze") == (409, {"error": "no_worker"})


async def test_only_who_drives_asks_from_the_page() -> None:
    edge = Edge()
    worker, driver, watcher = await edge.worker(), await edge.browser(), await edge.browser(subject="another")
    await edge.say(driver, {"type": "hijack_request"})
    worker.take()
    watcher.take()
    await edge.say(watcher, {"type": "analyze_req"})
    assert (worker.take(), watcher.take()) == ([], [])
    await edge.say(driver, {"type": "analyze_req"})
    assert [frame["type"] for frame in worker.take()] == ["analyze_req"]
