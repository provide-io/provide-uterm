#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A tunnel's agent reads tunnel frames, and nothing else.

What was typed came to it as bare text: it took the first two characters for the
header of a frame, and dropped the rest or wrote it somewhere else.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_js_values import JsBytes
from cf_session_doubles import Edge, Registry, Socket, bearer, for_everybody, signed_in

from provide.uterm.tunnel.protocol import CHANNEL_DATA, CHANNEL_HTTP, TunnelFrame, decode_frame
from provide.uterm.tunnel.token_hash import hash_token

AGENT = "the-token-of-the-agent"


def _tunnel() -> Edge:
    entry = {"visibility": "public", "owner": "alice", "worker_token_hash": hash_token(AGENT)}
    return Edge(registry=Registry({"s1": entry}))


async def _agent(edge: Edge) -> Socket:
    return await edge.join("/tunnel/s1", bearer(AGENT))


def _read(agent: Socket) -> list[TunnelFrame]:
    """The frames that came since the last look, as every agent reads them."""
    sent, agent.sent = agent.sent, []
    assert all(isinstance(message, JsBytes) for message in sent)
    return [decode_frame(message) for message in sent]


@pytest.mark.parametrize("typed", ["ls\r", "\x02\x00", "\x10\x02", "x", "\u00fc\U0001f600"])
@pytest.mark.parametrize("asleep", [False, True], ids=["awake", "after a sleep"])
async def test_what_is_typed_comes_on_the_terminals_channel(typed: str, asleep: bool) -> None:
    edge = _tunnel()
    agent = await _agent(edge)
    browser = await edge.browser()
    if asleep:
        edge.wake()
    edge.runtime.input_mode = "open"
    agent.sent = []
    await edge.say(browser, {"type": "input", "data": typed})
    assert _read(agent) == [TunnelFrame(channel=CHANNEL_DATA, flags=0, payload=typed.encode())]


async def test_so_does_what_the_holder_of_a_lease_sends() -> None:
    edge = _tunnel()
    agent = await _agent(edge)
    _, lease = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=signed_in())
    assert _read(agent) == []
    path = f"/worker/s1/hijack/{lease['hijack_id']}/send"
    assert (await edge.ask(path, method="POST", body={"keys": "ls\r"}, headers=signed_in()))[0] == 200
    assert [frame.payload for frame in _read(agent)] == [b"ls\r"]


CONTROLS: list[dict[str, Any]] = [
    {"type": "http_action", "id": "r1", "action": "forward"},
    {"type": "http_intercept_toggle", "enabled": True},
    {"type": "http_inspect_toggle", "enabled": False},
]


@pytest.mark.parametrize("control", CONTROLS, ids=lambda control: control["type"])
async def test_a_command_of_the_inspection_comes_on_its_channel(control: dict[str, Any]) -> None:
    edge = _tunnel()
    agent = await _agent(edge)
    edge.runtime.input_mode = "open"
    browser = await edge.browser()
    agent.sent = []
    await edge.say(browser, control)
    (frame,) = _read(agent)
    assert frame.channel == CHANNEL_HTTP
    assert json.loads(frame.payload).items() >= control.items()


async def test_it_is_sent_nothing_that_it_has_no_use_for() -> None:
    """No pause of a hijack, which it cannot do, not on arrival either."""
    edge = _tunnel()
    agent = await _agent(edge)
    lease = (await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=signed_in()))[1]
    later = await _agent(edge)
    await edge.ask(f"/worker/s1/hijack/{lease['hijack_id']}/step", method="POST", body={}, headers=signed_in())
    await edge.ask("/worker/s1/hijack/snapshot", headers=signed_in())
    await edge.ask(f"/worker/s1/hijack/{lease['hijack_id']}/release", method="POST", body={}, headers=signed_in())
    assert _read(agent) + _read(later) == []


async def test_any_other_worker_is_sent_what_it_was() -> None:
    edge = Edge(registry=for_everybody())
    worker = await edge.worker()
    edge.runtime.input_mode = "open"
    await edge.say(await edge.browser(), {"type": "input", "data": "ls\r"})
    assert worker.sent[-1] == "ls\r"


async def test_it_is_known_when_nothing_can_be_attached(monkeypatch: pytest.MonkeyPatch) -> None:
    def refuse(*_args: object) -> None:
        raise RuntimeError

    monkeypatch.setattr(Socket, "serializeAttachment", refuse)
    edge = _tunnel()
    agent = await _agent(edge)
    agent.sent = []
    assert await edge.runtime.push_worker_input("ls\r")
    assert [frame.payload for frame in _read(agent)] == [b"ls\r"]
