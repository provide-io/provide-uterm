#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the route of a browser gives its outbox, and what it leaves behind."""

from __future__ import annotations

import asyncio
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.server.bridge.browser_outbox import BrowserOutbox, SessionPace
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.routes import websockets_impl
from provide.uterm.server.bridge.routes.websockets_impl import _behind_an_outbox, _ws_browser_term

_SCREEN = {"type": "snapshot", "screen": "the last"}


class _Hub:
    def __init__(self) -> None:
        self.browser_paces: dict[str, SessionPace] = {}
        self.ws_idle_timeout_s = 12.5
        self._background_tasks: set[Any] = set()
        self.get_last_snapshot = AsyncMock(return_value=_SCREEN)
        self.request_screen_for = AsyncMock()


def _socket() -> Any:
    return SimpleNamespace(scope={"type": "websocket"}, receive=AsyncMock(), send=AsyncMock())


@pytest.fixture
def outboxes(monkeypatch: pytest.MonkeyPatch) -> list[tuple[Any, Any, dict[str, Any]]]:
    """What each outbox was made with."""
    made: list[tuple[Any, Any, dict[str, Any]]] = []

    def make(websocket: Any, pace: SessionPace, **options: Any) -> BrowserOutbox:
        made.append((websocket, pace, options))
        return BrowserOutbox(websocket, pace, **options)

    monkeypatch.setattr(websockets_impl, "BrowserOutbox", make)
    return made


async def test_an_outbox_is_given_the_screen_of_its_browser(
    monkeypatch: pytest.MonkeyPatch, outboxes: list[tuple[Any, Any, dict[str, Any]]]
) -> None:
    hub, websocket, served = _Hub(), _socket(), []

    async def serve(*args: Any) -> None:
        served.append(args)
        ((under, pace, options),) = outboxes
        assert under is websocket
        assert hub.browser_paces == {"w1": pace}
        assert options["idle_limit_s"] == 12.5
        assert await options["last_screen"]() == encode_control_frame(_SCREEN)
        hub.get_last_snapshot.return_value = None
        assert await options["last_screen"]() is None
        await options["ask_for_screen"]()

    monkeypatch.setattr(websockets_impl, "_ws_browser_term", serve)
    await _behind_an_outbox(hub, websocket, "w1")  # type: ignore[arg-type]

    ((of_hub, socket, worker_id),) = served
    assert (of_hub, worker_id) == (hub, "w1")
    # As this browser may see it, which the hub knows by the socket it was registered with.
    assert [call.args for call in hub.get_last_snapshot.await_args_list] == [("w1", socket)] * 2
    hub.request_screen_for.assert_awaited_once_with("w1", socket)
    assert hub.browser_paces == {}


async def test_the_browsers_of_a_session_have_one_pace(
    monkeypatch: pytest.MonkeyPatch, outboxes: list[tuple[Any, Any, dict[str, Any]]]
) -> None:
    hub, leaves = _Hub(), {"a": asyncio.Event(), "b": asyncio.Event()}
    waiting = iter(leaves.values())

    async def serve(*_args: Any) -> None:
        await next(waiting).wait()

    monkeypatch.setattr(websockets_impl, "_ws_browser_term", serve)
    first = asyncio.create_task(_behind_an_outbox(hub, _socket(), "w1"))  # type: ignore[arg-type]
    await asyncio.sleep(0)
    second = asyncio.create_task(_behind_an_outbox(hub, _socket(), "w1"))  # type: ignore[arg-type]
    await asyncio.sleep(0)
    pace = hub.browser_paces["w1"]
    assert [made[1] for made in outboxes] == [pace, pace]

    leaves["a"].set()
    await first
    assert hub.browser_paces == {"w1": pace}
    # The hub forgot the session meanwhile, and another one goes by its name.
    other = hub.browser_paces["w1"] = SessionPace()
    leaves["b"].set()
    await second
    assert hub.browser_paces == {"w1": other}


@pytest.mark.parametrize("only_watches", [False, True])
async def test_who_only_watches_is_not_told_who_is_there(only_watches: bool) -> None:
    hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "viewer")
    hub.deckmux_on_browser_connect = connect = AsyncMock(return_value=None)  # type: ignore[attr-defined]
    websocket = AsyncMock()
    websocket.state = SimpleNamespace(uterm_only_watches=only_watches, uterm_principal=None)
    websocket.receive_text.side_effect = websockets_impl.WebSocketDisconnect()
    async with asyncio.timeout(5):
        await _ws_browser_term(hub, websocket, "w1")
    assert connect.await_count == (0 if only_watches else 1)
    websocket.receive_text.assert_awaited_once()
    assert ('"presence_enabled":true' in websocket.send_text.await_args_list[0].args[0]) is not only_watches
