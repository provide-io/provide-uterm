#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser that nothing can be sent to any more, which nobody was told of."""

from __future__ import annotations

import asyncio

from cf_session_doubles import Edge, for_everybody
from cf_shell_viewer import SHELL, Viewer


async def test_the_shell_goes_on_for_the_others() -> None:
    edge = Edge(SHELL, for_everybody(SHELL))
    here, gone = await Viewer.of(edge), await Viewer.of(edge)
    gone.socket.fails = True
    async with asyncio.timeout(5):
        await here.type("help clear\r")
        await here.type("help clear\r")
    assert here.shown.count("terminal screen") == 2
    await asyncio.sleep(0)
    assert len(edge.runtime.browser_sockets) == 1


async def test_the_others_hear_that_it_holds_the_session_no_more() -> None:
    edge = Edge("s1", for_everybody())
    worker = await edge.worker()
    here, gone = await edge.browser(subject="here"), await edge.browser(subject="gone")
    await edge.say(gone, {"type": "hijack_request"})
    assert [frame["hijacked"] for frame in here.take() if frame["type"] == "hijack_state"] == [False, True]
    gone.fails = True
    await edge.runtime.webSocketMessage(worker, "output")
    async with asyncio.timeout(5):
        while not (states := [frame for frame in here.take() if frame["type"] == "hijack_state"]):
            await asyncio.sleep(0)
    assert states[-1]["hijacked"] is False
    assert worker.take()[-1]["action"] == "resume"
