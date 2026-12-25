#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a browser may have the worker do.

What applies to typing applies to every other command to the worker, as on the
hosted server: in open mode it takes an operator, in hijack mode the browser
that holds the hijack.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, Socket, for_everybody

from provide.uterm.control_channel import encode_control_frame

HTTP_COMMANDS = ("http_action", "http_intercept_toggle", "http_inspect_toggle")


async def _say(edge: Edge, browser: Socket, kind: str, **fields: Any) -> None:
    await edge.runtime.webSocketMessage(browser, encode_control_frame({"type": kind, **fields}))


async def _open(edge: Edge, role: str) -> tuple[Socket, Socket]:
    worker, browser = await edge.worker(), await edge.browser(role)
    worker.take()
    browser.take()
    return worker, browser


def _kinds(socket: Socket) -> list[str]:
    return [frame["type"] for frame in socket.take()]


@pytest.mark.parametrize("kind", HTTP_COMMANDS)
async def test_a_viewer_does_not_command_the_http_inspection(kind: str) -> None:
    edge = Edge(registry=for_everybody())
    edge.runtime.input_mode = "open"
    worker, viewer = await _open(edge, "viewer")
    await _say(edge, viewer, kind, id="r1", action="drop")
    assert _kinds(worker) == []
    assert [frame["message"] for frame in viewer.take()] == ["viewer_cannot_send"]


@pytest.mark.parametrize("kind", HTTP_COMMANDS)
async def test_an_operator_does_in_open_mode(kind: str) -> None:
    edge = Edge(registry=for_everybody())
    edge.runtime.input_mode = "open"
    worker, operator = await _open(edge, "operator")
    await _say(edge, operator, kind, id="r1", action="drop")
    assert [(frame["type"], frame["id"], frame["action"]) for frame in worker.take()] == [(kind, "r1", "drop")]


@pytest.mark.parametrize("kind", HTTP_COMMANDS)
async def test_in_hijack_mode_only_the_holder_does(kind: str) -> None:
    edge = Edge(registry=for_everybody())
    worker, holder = await _open(edge, "admin")
    other = await edge.browser("admin")
    other.take()
    await _say(edge, holder, kind)
    assert [frame["message"] for frame in holder.take()] == ["not_hijacked"]

    await _say(edge, holder, "hijack_request")
    worker.take()
    other.take()
    await _say(edge, other, kind)
    assert _kinds(worker) == []
    assert [frame["message"] for frame in other.take()] == ["not_owner"]
    await _say(edge, holder, kind)
    assert _kinds(worker) == [kind]
