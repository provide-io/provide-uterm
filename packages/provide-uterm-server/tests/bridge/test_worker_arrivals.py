#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Of two connections of one worker the newer one stays, whichever is registered last.

A worker that lost its connection comes back at once. The answer to its first
upgrade may still be on its way, and that connection is registered after it.
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from fastapi import APIRouter, WebSocketDisconnect

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.connection import WorkerReplacedError, close_inactive, worker_arrivals
from provide.uterm.server.bridge.routes import websockets_impl
from provide.uterm.server.bridge.routes.websockets_impl import _ws_worker_term
from provide.uterm.tunnel import fastapi_routes
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes

_TIMEOUT_S = 5.0


class _Worker:
    """The socket of a worker, whose upgrade is answered when the test says so."""

    def __init__(self, *, close_raises: Exception | None = None) -> None:
        self.headers: dict[str, str] = {}
        self.scope: dict[str, Any] = {}
        self.state = SimpleNamespace()
        self.answered = asyncio.Event()
        self.gone = asyncio.Event()
        self.says: list[Any] = []
        self.closed: list[tuple[int, str | None]] = []
        self._close_raises = close_raises

    async def accept(self) -> None:
        await self.answered.wait()

    async def receive_text(self) -> str:
        await self.gone.wait()
        if self.says:
            return self.says.pop()
        raise WebSocketDisconnect(1006)

    async def receive_bytes(self) -> bytes:
        await self.gone.wait()
        if self.says:
            return self.says.pop()
        raise WebSocketDisconnect(1006)

    async def send_text(self, _text: str) -> None:
        pass

    async def send_bytes(self, _data: bytes) -> None:
        pass

    async def close(self, code: int = 1000, reason: str | None = None) -> None:
        self.closed.append((code, reason))
        if self._close_raises is not None:
            raise self._close_raises


def _serve(kind: str, hub: TermHub, worker: _Worker) -> asyncio.Task[None]:
    if kind == "worker":
        return asyncio.create_task(_ws_worker_term(hub, worker, "w1"))  # type: ignore[arg-type]
    router = APIRouter()
    register_tunnel_routes(hub, router)
    (route,) = router.routes
    return asyncio.create_task(route.endpoint(worker, "w1"))  # type: ignore[attr-defined]


async def _until_active(hub: TermHub, worker: _Worker) -> None:
    async with asyncio.timeout(_TIMEOUT_S):
        while not await hub.is_active_worker("w1", worker):  # type: ignore[arg-type]
            await asyncio.sleep(0)


@pytest.mark.parametrize("close_raises", [None, RuntimeError("it is gone")])
@pytest.mark.parametrize("newer_kind", ["worker", "tunnel"])
@pytest.mark.parametrize("older_kind", ["worker", "tunnel"])
async def test_an_older_connection_displaces_no_newer_one(
    older_kind: str, newer_kind: str, close_raises: Exception | None, monkeypatch: pytest.MonkeyPatch
) -> None:
    said: list[tuple[Any, ...]] = []
    module = {"worker": websockets_impl, "tunnel": fastapi_routes}[older_kind]
    monkeypatch.setattr(
        module,
        "logger",
        SimpleNamespace(info=lambda *args: said.append(args), debug=lambda *_: None, warning=lambda *_: None),
    )
    hub = TermHub(allow_workers_without_token=True)
    older, newer = _Worker(close_raises=close_raises), _Worker()
    first = _serve(older_kind, hub, older)
    await asyncio.sleep(0)
    newer.answered.set()
    second = _serve(newer_kind, hub, newer)
    await _until_active(hub, newer)

    older.answered.set()
    await asyncio.wait_for(first, _TIMEOUT_S)

    assert await hub.is_active_worker("w1", newer)  # type: ignore[arg-type]
    assert older.closed == [(4409, "another connection of this worker took over")]
    assert newer.closed == []
    contract = Path(__file__).resolve().parents[4] / "spec/tunnel_diagnostics.json"
    event = "worker_replaced_before_registration"
    assert json.loads(contract.read_text(encoding="utf-8"))[event] == {}
    assert [args for args in said if args[0].startswith(event)] == [(event,)]
    newer.gone.set()
    await asyncio.wait_for(second, _TIMEOUT_S)


@pytest.mark.parametrize("kind", ["worker", "tunnel"])
@pytest.mark.parametrize("close_raises", [None, RuntimeError("it is gone")])
async def test_a_newer_connection_displaces_the_older_one(kind: str, close_raises: Exception | None) -> None:
    """The older one is told, so that it does not come back and displace the newer."""
    hub = TermHub(allow_workers_without_token=True)
    older, newer = _Worker(close_raises=close_raises), _Worker()
    older.answered.set()
    newer.answered.set()
    first = _serve(kind, hub, older)
    await _until_active(hub, older)
    second = _serve(kind, hub, newer)
    await _until_active(hub, newer)
    await asyncio.gather(*hub._background_tasks)
    assert older.closed == [(4409, "another connection of this worker took over")]
    assert newer.closed == []
    await hub.register_worker("w1", newer)  # type: ignore[arg-type]
    assert not hub._background_tasks  # it is not told to give way to itself
    for worker, task in ((older, first), (newer, second)):
        worker.gone.set()
        await asyncio.wait_for(task, _TIMEOUT_S)


@pytest.mark.parametrize("close_raises", [None, RuntimeError("it is gone")])
@pytest.mark.parametrize(
    ("since", "closed"),
    [
        ("another took its place", (4409, "another connection of this worker took over")),
        ("it was disconnected", (1000, None)),
        ("it was forgotten", (1000, None)),
    ],
)
@pytest.mark.parametrize(("kind", "says"), [("worker", "a line"), ("tunnel", b"\x01\x00a line")])
async def test_a_connection_that_no_longer_counts_is_told_why(
    kind: str, says: Any, since: str, closed: tuple[int, str | None], close_raises: Exception | None
) -> None:
    """Only if another took its place, for a worker that is told so does not come back."""
    hub = TermHub(allow_workers_without_token=True)
    worker = _Worker(close_raises=close_raises)
    worker.answered.set()
    worker.says.append(says)
    served = _serve(kind, hub, worker)
    await _until_active(hub, worker)
    state = hub.registry.get("w1")
    assert state is not None
    # None of these closes the connection, so that what is seen comes from its route.
    state.worker_ws = _Worker() if since == "another took its place" else None  # type: ignore[assignment]
    if since == "it was forgotten":
        del hub.registry._workers["w1"]
    worker.gone.set()
    await asyncio.wait_for(served, _TIMEOUT_S)
    assert worker.closed == [closed]


async def test_a_tunnel_that_gave_way_leaves_its_session_connected() -> None:
    hub = TermHub(allow_workers_without_token=True)
    said: list[bool] = []

    async def set_tunnel_connected(_worker_id: str, connected: bool) -> None:
        said.append(connected)

    registry = SimpleNamespace(set_tunnel_connected=set_tunnel_connected)
    older, newer = _Worker(), _Worker()
    tasks = []
    for worker in (older, newer):
        worker.scope["app"] = SimpleNamespace(state=SimpleNamespace(uterm_registry=registry))
        worker.answered.set()
        tasks.append(_serve("tunnel", hub, worker))
        await _until_active(hub, worker)
    older.gone.set()
    await asyncio.wait_for(tasks[0], _TIMEOUT_S)
    assert said == [True, True]
    newer.gone.set()
    await asyncio.wait_for(tasks[1], _TIMEOUT_S)
    assert said == [True, True, False]


async def test_only_a_connection_that_stands_is_not_displaced() -> None:
    """Once the newer one is gone, the older one is better than none."""
    hub = TermHub(allow_workers_without_token=True)
    older, newer, anybody = _Worker(), _Worker(), _Worker()
    early, late = next(worker_arrivals), next(worker_arrivals)
    assert early < late
    await hub.register_worker("w1", newer, arrival=late)  # type: ignore[arg-type]
    with pytest.raises(WorkerReplacedError, match=r"^w1$"):
        await hub.register_worker("w1", older, arrival=early)  # type: ignore[arg-type]
    assert await hub.is_active_worker("w1", newer)  # type: ignore[arg-type]
    # The one that stands may be registered again, with the number it has.
    await hub.register_worker("w1", newer, arrival=late)  # type: ignore[arg-type]

    await hub.deregister_worker("w1", newer)  # type: ignore[arg-type]
    await hub.register_worker("w1", older, arrival=early)  # type: ignore[arg-type]
    assert await hub.is_active_worker("w1", older)  # type: ignore[arg-type]
    # The number that counts is that of the one that stands.
    await hub.register_worker("w1", newer, arrival=late)  # type: ignore[arg-type]
    assert await hub.is_active_worker("w1", newer)  # type: ignore[arg-type]
    # Whoever says nothing arrives now.
    await hub.register_worker("w1", anybody)  # type: ignore[arg-type]
    assert await hub.is_active_worker("w1", anybody)  # type: ignore[arg-type]


async def test_one_that_no_longer_counts_may_be_gone_already() -> None:
    worker = _Worker(close_raises=RuntimeError("it is gone"))
    await close_inactive(TermHub(), "w1", worker)  # type: ignore[arg-type]
    assert worker.closed == [(1000, None)]
