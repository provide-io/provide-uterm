#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A tunnel's agent cuts its output into frames anywhere, also within a character."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Socket, bearer

GOLDEN: dict[str, Any] = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "workerframes_golden.json").read_text("utf-8")
)
EURO = "\N{EURO SIGN}".encode()
UNKNOWN = "\N{REPLACEMENT CHARACTER}"


class _Tunnel:
    """The agent of a tunnel, and somebody who watches."""

    def __init__(self, edge: Edge, agent: Socket, browser: Socket) -> None:
        self.edge, self.agent, self.browser = edge, agent, browser

    async def prints(self, payload: bytes, channel: int = 1, flags: int = 0) -> None:
        await self.edge.runtime.webSocketMessage(self.agent, bytes([channel, flags]) + payload)

    async def goes(self) -> None:
        await self.edge.runtime.webSocketClose(self.agent, 1000, "", True)

    def shown(self) -> list[str]:
        return [frame["data"] for frame in self.browser.take() if frame["type"] == "data"]

    def noted(self) -> str | None:
        return self.edge.runtime._attachment_data(self.agent).get("unfinished")


@pytest.fixture
async def tunnel() -> _Tunnel:
    edge = Edge()
    return _Tunnel(edge, await edge.join("/tunnel/s1", bearer(WORKER_BEARER)), await edge.browser())


@pytest.mark.parametrize("row", GOLDEN["tunnel_data"], ids=lambda row: row["name"])
async def test_what_is_shown_is_what_the_hosted_server_shows(row: dict[str, Any], tunnel: _Tunnel) -> None:
    for frame in row["frames"]:
        await tunnel.prints(bytes.fromhex(frame["hex"]), frame["channel"], frame["flags"])
    if row["ends"]:
        await tunnel.goes()
    assert "".join(tunnel.shown()) == row["shown"]


async def test_nothing_is_shown_or_put_away_until_there_is_a_character(tunnel: _Tunnel) -> None:
    await tunnel.prints(EURO[:2])
    assert tunnel.shown() == []
    assert tunnel.edge.runtime.last_snapshot is None
    await tunnel.prints(EURO[2:])
    assert tunnel.shown() == ["\N{EURO SIGN}"]
    assert (tunnel.edge.runtime.last_snapshot or {})["screen"] == "\N{EURO SIGN}"


async def test_the_object_may_sleep_between_the_two(tunnel: _Tunnel) -> None:
    await tunnel.prints(b"a" + EURO[:1])
    tunnel.edge.wake()
    await tunnel.prints(EURO[1:] + b"b")
    assert "".join(tunnel.shown()) == "a\N{EURO SIGN}b"


async def test_the_object_may_sleep_before_the_agent_goes(tunnel: _Tunnel) -> None:
    await tunnel.prints(EURO[:1])
    tunnel.edge.wake()
    await tunnel.goes()
    assert tunnel.shown() == [UNKNOWN]


async def test_nothing_is_noted_for_text_that_is_whole(tunnel: _Tunnel) -> None:
    before, said = tunnel.agent.attachment, tunnel.edge.runtime._attachment_data(tunnel.agent)
    await tunnel.prints(EURO)
    assert tunnel.agent.attachment is before
    await tunnel.prints(EURO[:1])
    assert tunnel.noted() == '[[1,"e2"]]'
    await tunnel.prints(EURO[1:])
    assert tunnel.edge.runtime._attachment_data(tunnel.agent) == said


async def test_so_many_channels_may_each_have_half_a_character(tunnel: _Tunnel) -> None:
    channels = [1, 2, *range(4, 18)]
    for channel in channels:
        await tunnel.prints(EURO[:1], channel)
    assert tunnel.shown() == []
    # What is attached to a socket has to be short.
    await tunnel.prints(EURO[:1], 18)
    assert tunnel.shown() == [UNKNOWN]
    for channel in channels:
        await tunnel.prints(EURO[1:], channel)
    assert tunnel.shown() == ["\N{EURO SIGN}"] * 16
    assert tunnel.noted() is None


async def test_nothing_is_said_of_the_agent_that_another_took_over_from(tunnel: _Tunnel) -> None:
    await tunnel.prints(EURO[:1])
    await tunnel.edge.join("/tunnel/s1", bearer(WORKER_BEARER))
    await tunnel.goes()
    assert tunnel.shown() == []
