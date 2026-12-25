#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever closes a socket waits to hear that back.

workerd does not answer for a socket that an object may sleep behind, and the
other end then waits some ten seconds and takes the connection for broken.
"""

from __future__ import annotations

import pytest
from cf_session_doubles import Edge, Socket


async def _joined(edge: Edge, kind: str) -> Socket:
    return await {"browser": edge.browser, "worker": edge.worker, "raw": edge.raw}[kind]()


@pytest.mark.parametrize("kind", ["browser", "worker", "raw"])
@pytest.mark.parametrize(("code", "answer"), [(1000, 1000), (1001, 1001), (4410, 4410), (1005, 1000), (1006, 1000)])
async def test_a_close_is_answered_with_its_own_code(kind: str, code: int, answer: int) -> None:
    """What only stands for the absence of a code is not one that may be sent."""
    edge = Edge()
    socket = await _joined(edge, kind)
    await edge.runtime.webSocketClose(socket, code, "bye", True)
    assert socket.closed == (answer, "")


async def test_an_answer_that_fails_keeps_nobody_from_leaving() -> None:
    edge = Edge()
    browser = await edge.browser()
    browser.close = lambda *_: (_ for _ in ()).throw(RuntimeError("closed already"))  # type: ignore[method-assign]
    await edge.runtime.webSocketClose(browser, 1000, "")
    assert edge.runtime.browser_sockets == {}


async def test_whoever_left_is_told_nothing_more() -> None:
    """The runtime goes on listing a socket that is closing, and nothing can be sent on it."""
    edge = Edge()
    worker, leaving, staying = await edge.worker(), await edge.browser(), await edge.browser()
    edge.runtime.meta["presence"] = True
    for socket in (leaving, staying):
        socket.take()
    await edge.say(leaving, {"type": "hijack_request"})
    leaving.lists_when_closed = True
    staying.take()
    await edge.runtime.webSocketClose(leaving, 1000, "")
    assert [frame["type"] for frame in staying.take()] == ["presence_leave", "hijack_state"]
    assert [frame.get("action") for frame in worker.take()] == ["pause", "resume"]
    assert leaving.refused_sends == 0


async def test_who_arrives_is_told_who_else_is_there() -> None:
    """Only browsers, only the others, and nobody who is leaving."""
    edge = Edge()
    await edge.worker()
    leaving, staying = await edge.browser(), await edge.browser()
    edge.runtime.meta["presence"] = True
    leaving.lists_when_closed = True
    leaving.close(1000, "")
    arriving = await edge.browser()
    (sync,) = [frame for frame in arriving.take() if frame["type"] == "presence_sync"]
    named = [user["user_id"] for user in sync["users"]]
    assert edge.runtime.ws_key(staying) in named
    assert edge.runtime.ws_key(leaving) not in named
