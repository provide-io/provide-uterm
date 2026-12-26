#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a connection held is given back when it ends, also when its handler is cancelled meanwhile."""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

import anyio
import pytest
from fastapi import FastAPI

from provide.uterm.control_channel import encode_control_frame
from provide.uterm.deckmux import DeckMuxMixin
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.routes import departure
from provide.uterm.server.bridge.routes.departure import see_through
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes

if TYPE_CHECKING:
    from collections.abc import Callable

pytestmark = pytest.mark.timeout(10)


class _Peer:
    """The other end of a socket of *app*; it takes nothing while ``reads`` is not set."""

    def __init__(self, app: FastAPI, path: str) -> None:
        self.reads = asyncio.Event()
        self.reads.set()
        self.got = ""
        self._says: asyncio.Queue[dict[str, Any]] = asyncio.Queue()
        self._says.put_nowait({"type": "websocket.connect"})
        self.scope = anyio.CancelScope()
        self.handler = asyncio.create_task(self._serve(app, path))

    async def _serve(self, app: FastAPI, path: str) -> None:
        with self.scope:
            scope = {"type": "websocket", "path": path, "headers": [], "query_string": b"", "client": ("test", 1)}
            await app(scope, self._says.get, self._take)

    async def _take(self, message: dict[str, Any]) -> None:
        await self.reads.wait()
        self.got += message.get("text") or ""

    def says(self, frame: dict[str, Any]) -> None:
        self._says.put_nowait({"type": "websocket.receive", "text": encode_control_frame(frame)})

    def leaves(self) -> None:
        self._says.put_nowait({"type": "websocket.disconnect", "code": 1000})

    async def until(self, text: str) -> None:
        await _until(lambda: text in self.got)


async def _until(true: Callable[[], object]) -> None:
    while not true():
        await asyncio.sleep(0.001)


class _Hub(DeckMuxMixin, TermHub):
    """As the server's own, one that tells the others of a session who left."""

    def __init__(self, **options: Any) -> None:
        super().__init__(**options)
        self._deckmux_init()


def _hub_and_app() -> tuple[TermHub, FastAPI]:
    hub = _Hub(resolve_browser_role=lambda _ws, _worker_id: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    return hub, app


def _cancel_once(peer: _Peer) -> None:
    # As a server does that shuts down.
    peer.handler.cancel("the server ends")


def _cancel_the_scope(peer: _Peer) -> None:
    # As a client in a test does. It cancels anew whenever the handler waits.
    peer.scope.cancel()


@pytest.mark.parametrize("cancel", [_cancel_once, _cancel_the_scope])
async def test_a_hijack_is_given_back_though_another_browser_does_not_read(cancel: Callable[[_Peer], None]) -> None:
    hub, app = _hub_and_app()
    changes: list[tuple[str, bool, str | None]] = []
    hub._on_hijack_changed = lambda *change: changes.append(change)
    worker = _Peer(app, "/ws/worker/w1/term")
    await _until(lambda: hub.registry.get("w1"))
    holder = _Peer(app, "/ws/browser/w1/term")
    other = _Peer(app, "/ws/browser/w1/term")
    await holder.until('"hello"')
    await _until(lambda: not hub._startup_pending_browsers)
    holder.says({"type": "hijack_request"})
    await other.until('"hijacked":true')
    # Which the hub is told only after that.
    await _until(lambda: changes)
    state = hub.registry.get("w1")
    assert state is not None
    other.reads.clear()
    other.got = worker.got = ""
    changes.clear()

    holder.leaves()
    # The other one is being sent something, and does not take it.
    await _until(lambda: any(outbox._sending for outbox in hub.browser_paces["w1"].outboxes))
    cancel(holder)
    await asyncio.wait({holder.handler})

    assert holder.handler.cancelled() is (cancel is _cancel_once)
    assert state.hijack_owner is None
    assert changes == [("w1", False, None)]
    assert "hijack_released" in [event["type"] for event in state.events]
    assert len(state.browsers) == len(hub.browser_paces["w1"].outboxes) == 1
    await worker.until('"action":"resume"')
    other.reads.set()
    await other.until('"hijacked":false')

    for peer in (other, worker):
        peer.leaves()
        await peer.handler
    assert hub.registry.get("w1") is None
    await _until(lambda: not hub._background_tasks)
    # Nor does anybody look after the leases of a session that is gone.
    assert asyncio.all_tasks() == {asyncio.current_task()}


@pytest.mark.parametrize("path", ["/ws/worker/w1/term", "/tunnel/w1"])
@pytest.mark.parametrize("cancel", [_cancel_once, _cancel_the_scope])
async def test_a_worker_that_goes_while_the_browsers_are_told_that_it_came_is_gone(
    path: str, cancel: Callable[[_Peer], None]
) -> None:
    hub, app = _hub_and_app()
    browser = _Peer(app, "/ws/browser/w1/term")
    await browser.until('"hello"')
    await _until(lambda: not hub._startup_pending_browsers)
    browser.reads.clear()

    worker = _Peer(app, path)
    await _until(lambda: any(outbox._sending for outbox in hub.browser_paces["w1"].outboxes))
    cancel(worker)
    await asyncio.wait({worker.handler})

    state = hub.registry.get("w1")
    assert state is not None
    assert state.worker_ws is None
    browser.reads.set()
    await browser.until('"worker_disconnected"')
    browser.leaves()
    await browser.handler
    assert hub.registry.get("w1") is None
    assert hub.browser_paces == {}


async def test_the_first_cancellation_is_handed_on_at_the_end() -> None:
    hub, done = TermHub(), asyncio.Event()

    async def departure_() -> None:
        await done.wait()

    waiting = asyncio.create_task(see_through(hub, departure_()))
    for message in ("the first", "the second"):
        await asyncio.sleep(0)
        await asyncio.sleep(0)
        assert waiting.cancel(message)
    await asyncio.sleep(0.01)
    assert not waiting.done()
    assert len(hub._background_tasks) == 1
    done.set()
    with pytest.raises(asyncio.CancelledError) as raised:
        await waiting
    assert raised.value.args == ("the first",)
    assert not hub._background_tasks


async def test_what_fails_is_told() -> None:
    async def departure_() -> None:
        raise LookupError("no such session")

    with pytest.raises(LookupError, match="no such session"):
        await see_through(TermHub(), departure_())


@pytest.mark.parametrize("is_cancelled", [False, True])
async def test_a_handler_does_not_stay_for_longer_than_the_limit(
    monkeypatch: pytest.MonkeyPatch, is_cancelled: bool
) -> None:
    monkeypatch.setattr(departure, "_LIMIT_S", 0.05)
    hub, done, ended = TermHub(), asyncio.Event(), asyncio.Event()

    async def departure_() -> None:
        await done.wait()
        ended.set()

    began = asyncio.get_running_loop().time()
    waiting = asyncio.create_task(see_through(hub, departure_()))
    await asyncio.sleep(0.01)
    if is_cancelled:
        waiting.cancel()
    await asyncio.wait({waiting})
    assert 0.05 <= asyncio.get_running_loop().time() - began < 1
    assert waiting.cancelled() is is_cancelled
    # It goes on by itself, unless the hub shuts down.
    assert not ended.is_set()
    done.set()
    await ended.wait()


async def test_a_hub_that_shuts_down_ends_what_goes_on() -> None:
    hub = TermHub()
    waiting = asyncio.create_task(see_through(hub, asyncio.Event().wait()))  # type: ignore[arg-type]
    await asyncio.sleep(0.01)
    waiting.cancel()
    async with asyncio.timeout(1):
        await hub.shutdown()
        await asyncio.wait({waiting})
    assert waiting.cancelled()
