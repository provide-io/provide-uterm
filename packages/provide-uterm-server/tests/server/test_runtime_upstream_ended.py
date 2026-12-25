#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session whose program or peer has ended is not "running, connected"."""

from __future__ import annotations

import asyncio
import contextlib
from collections.abc import Callable
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, patch

import pytest

from provide.uterm.server.connectors.ssh import SshSessionConnector
from provide.uterm.server.connectors.telnet import TelnetSessionConnector
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.runtime import HostedSessionRuntime

_TIMEOUT_S = 5.0


class _Connector:
    """One that has *output* to say and then ends, unless it *stays*."""

    def __init__(self, *output: str, stays: bool = False) -> None:
        self._output = list(output)
        self._stays = stays
        self.up = True
        self.stopped = 0

    def is_connected(self) -> bool:
        return self.up

    async def poll_messages(self) -> list[dict[str, Any]]:
        if self._output:
            return [{"type": "term", "data": self._output.pop(0), "ts": 1.0}]
        if self._stays:
            await asyncio.sleep(0.01)
        else:
            self.up = False
        return []

    async def set_mode(self, _mode: str) -> list[dict[str, Any]]:
        return []

    async def get_snapshot(self) -> dict[str, Any]:
        return {"type": "snapshot", "screen": "", "ts": 1.0}

    async def stop(self) -> None:
        self.up = False
        self.stopped += 1


class _Hub:
    """The hub's end of the worker's socket."""

    def __init__(self, *, lost: bool = False) -> None:
        self.received: list[str] = []
        self._lost = lost

    async def __aenter__(self) -> _Hub:
        return self

    async def __aexit__(self, *_: object) -> None:
        return None

    async def send(self, raw: str) -> None:
        self.received.append(raw)

    async def recv(self) -> str:
        if self._lost:
            raise ConnectionResetError("hub went away")
        await asyncio.Event().wait()
        raise AssertionError("unreachable")


def _runtime() -> HostedSessionRuntime:
    definition = SessionDefinition(session_id="s1", display_name="s", connector_type="shell", auto_start=False)
    return HostedSessionRuntime(definition, public_base_url="http://hub.example", recording=RecordingConfig())


@contextlib.asynccontextmanager
async def _running(rt: HostedSessionRuntime, connect: Callable[..., Any], *connectors: _Connector) -> Any:
    start = AsyncMock(side_effect=list(connectors))
    with patch.object(rt, "_start_connector", start), patch("websockets.connect", connect):
        await rt.start()
        try:
            yield start
        finally:
            await rt.stop()


async def _until(condition: Callable[[], bool]) -> None:
    async with asyncio.timeout(_TIMEOUT_S):
        while not condition():
            await asyncio.sleep(0.005)


async def test_the_session_ends_with_its_upstream() -> None:
    """And the program is not run a second time, which would be a second command to whoever gave it."""
    rt, hub, connector = _runtime(), _Hub(), _Connector("one ", "two")
    async with _running(rt, lambda *_a, **_k: hub, connector) as start:
        await _until(lambda: rt._task is not None and rt._task.done())
        status = rt.status()
        assert (status.lifecycle_state, status.connected) == ("stopped", False)
        assert status.last_error == "the session's program or peer ended"
        assert status.stopped_at is not None
        assert start.await_count == 1
    assert connector.stopped == 1
    assert "".join(hub.received).endswith("one two")


async def test_a_session_that_ended_while_the_hub_was_away_is_not_begun_again() -> None:
    rt, connector = _runtime(), _Connector(stays=True)

    def connect(*_a: Any, **_k: Any) -> _Hub:
        connector.up = False
        return _Hub(lost=True)

    async with _running(rt, connect, connector) as start:
        await _until(lambda: rt._task is not None and rt._task.done())
        assert rt.status().lifecycle_state == "stopped"
        assert rt.status().last_error == "the session's program or peer ended"
        assert start.await_count == 1


async def test_it_may_be_started_again() -> None:
    rt = _runtime()
    async with _running(rt, lambda *_a, **_k: _Hub(), _Connector(), _Connector(stays=True)) as start:
        await _until(lambda: rt._task is not None and rt._task.done())
        await rt.start()
        await _until(lambda: rt.status().lifecycle_state == "running")
        assert rt.status().last_error is None
        assert start.await_count == 2


async def test_the_last_error_goes_with_the_recovery() -> None:
    rt, connector = _runtime(), _Connector(stays=True)
    answers: list[Any] = [_Hub(lost=True), _Hub()]
    seen: list[str | None] = []

    def connect(*_a: Any, **_k: Any) -> Any:
        seen.append(rt.status().last_error)
        return answers.pop(0)

    async with _running(rt, connect, connector) as start:
        await _until(lambda: not answers and rt.status().lifecycle_state == "running")
        assert seen == [None, "hub went away"]
        assert rt.status().last_error is None
        assert rt.status().connected
        assert start.await_count == 1  # the upstream was never away


async def test_the_last_screen_is_kept() -> None:
    rt, connector = _runtime(), _Connector("bye")
    kept: list[Any] = []

    async def save_now(one: Any) -> None:
        kept.append((one, one.stopped))

    rt._screen_keeper = SimpleNamespace(  # type: ignore[assignment]
        save_now=save_now, save_if_due=AsyncMock(), attach=lambda _c: None, note_output=lambda _now: None
    )
    async with _running(rt, lambda *_a, **_k: _Hub(), connector):
        await _until(lambda: rt._task is not None and rt._task.done())
    assert kept == [(connector, 0)]


def _ssh(read: AsyncMock) -> SshSessionConnector:
    connector = SshSessionConnector("s1", "s", {"host": "h.example", "username": "u", "insecure_no_host_check": True})
    connector._stdout = SimpleNamespace(read=read)  # type: ignore[assignment]
    connector._stdin = connector._conn = SimpleNamespace()  # type: ignore[assignment]
    connector._connected = True
    return connector


@pytest.mark.parametrize("end", [b"", ConnectionResetError("lost"), RuntimeError("anything")])
async def test_an_ssh_shell_that_ended_is_not_connected(end: Any) -> None:
    connector = _ssh(AsyncMock(side_effect=[b"last", end]))
    assert (await connector.poll_messages())[0]["data"] == "last"
    assert connector.is_connected()
    assert await connector.poll_messages() == []
    assert not connector.is_connected()


async def test_a_silent_ssh_shell_is_connected() -> None:
    connector = _ssh(AsyncMock(side_effect=TimeoutError))
    assert await connector.poll_messages() == []
    assert connector.is_connected()


async def test_a_telnet_peer_that_hung_up_ends_the_session() -> None:
    """Over a real socket: what it said last arrives, and then the session is over."""

    async def serve(_reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        writer.write(b"goodbye")
        await writer.drain()
        writer.close()

    server = await asyncio.start_server(serve, "127.0.0.1", 0)
    host, port = server.sockets[0].getsockname()[:2]
    rt, hub = _runtime(), _Hub()

    async def start_connector() -> TelnetSessionConnector:
        connector = TelnetSessionConnector("s1", "s", {"host": host, "port": port})
        await connector.start()
        return connector

    async with server:
        with (
            patch.object(rt, "_start_connector", start_connector),
            patch("websockets.connect", lambda *_a, **_k: hub),
        ):
            await rt.start()
            await _until(lambda: rt._task is not None and rt._task.done())
    assert "goodbye" in "".join(hub.received)
    assert (rt.status().lifecycle_state, rt.status().connected) == ("stopped", False)
