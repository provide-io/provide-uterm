#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The last output of a program is read, however late the server gets to it."""

from __future__ import annotations

import asyncio
import os
import time
from unittest.mock import patch

import pytest

from provide.uterm.pty.connector import PTYConnector

from ._connector_helpers import make_connector


async def _read_to_the_end(connector: PTYConnector) -> str:
    screen = ""
    for _ in range(200):
        for message in await connector.poll_messages():
            screen = message["screen"]
        if not connector.is_connected():
            return screen
        await asyncio.sleep(0.02)
    raise AssertionError(f"it did not end: {screen!r}")


async def test_nothing_is_lost_while_the_server_is_busy() -> None:
    connector = make_connector("/bin/echo", ["hi"])
    await connector.start()
    try:
        # macOS drops what a program wrote 0.6 s after its end, unless somebody
        # else has the terminal open.
        await asyncio.sleep(1.0)
        assert await _read_to_the_end(connector) == "hi\r\n"
    finally:
        await connector.stop()


async def test_all_of_a_long_output_is_read() -> None:
    connector = make_connector("/bin/sh", ["-c", "i=0; while [ $i -lt 3000 ]; do echo $i; i=$((i+1)); done"])
    await connector.start()
    try:
        screen = await _read_to_the_end(connector)
    finally:
        await connector.stop()
    # macOS may write the carriage return of a line twice when its buffer is full.
    assert screen.replace("\r", "") == "".join(f"{i}\n" for i in range(3000))


async def test_typing_after_a_program_has_ended_still_shows_what_it_said() -> None:
    connector = make_connector("/bin/sh", ["-c", "echo last words"])
    await connector.start()
    try:
        await asyncio.sleep(0.5)
        for _ in range(3):
            await connector.handle_input("x")
        assert await _read_to_the_end(connector) == "last words\r\n"
    finally:
        await connector.stop()


@pytest.mark.parametrize("paused", [False, True])
@pytest.mark.parametrize("by_poll", [False, True])
async def test_a_failed_write_reads_to_the_end_first(
    monkeypatch: pytest.MonkeyPatch, by_poll: bool, paused: bool
) -> None:
    """Nobody polls a terminal that has ended, so what it holds is taken with the write that finds it gone."""
    connector = make_connector("/bin/true")
    connector._master_fd, connector._connected = MASTER, True
    reads = [b"last ", "w\u00f6".encode()[:2], "w\u00f6".encode()[2:] + b"rds"]

    def read(_fd: int, _size: int) -> bytes:
        if not reads:
            raise OSError(5, "gone")
        return reads.pop(0)

    monkeypatch.setattr(os, "read", read)
    monkeypatch.setattr(os, "write", lambda _fd, _data: (_ for _ in ()).throw(OSError(5, "gone")))
    if paused:
        await connector.handle_control("flow_pause")
    if by_poll:
        connector._input += b"x"
        messages = await connector.poll_messages()
    else:
        messages = await connector.handle_input("x")
    assert not connector.is_connected()
    assert [(message["type"], message["screen"]) for message in messages] == [("snapshot", "last w\u00f6rds")]


async def test_a_write_that_fails_with_nothing_left_ends_it_without_a_word(monkeypatch: pytest.MonkeyPatch) -> None:
    connector = make_connector("/bin/true")
    connector._master_fd, connector._connected = MASTER, True
    connector._input += b"x"
    monkeypatch.setattr(os, "read", lambda _fd, _size: (_ for _ in ()).throw(BlockingIOError()))
    monkeypatch.setattr(os, "write", lambda _fd, _data: (_ for _ in ()).throw(OSError(5, "gone")))
    assert await connector.poll_messages() == []
    assert not connector.is_connected()


@pytest.mark.parametrize("wait", [0.0, 0.3])
async def test_a_program_whose_output_nobody_reads_is_stopped_at_once(wait: float) -> None:
    connector = make_connector("/bin/echo", ["hi"])
    await connector.start()
    await asyncio.sleep(wait)
    begun = time.monotonic()
    await connector.stop()
    assert time.monotonic() - begun < 0.5


MASTER, SLAVE, CHILD = 71, 72, 4242


class _Terminal:
    """A terminal whose reads and whose child's end follow a script."""

    def __init__(self, reads: list[bytes | None], ended: list[int | None]) -> None:
        # A read of None finds nothing; an end of None is that of a child reaped elsewhere.
        self.reads, self.ended = [*reads], [*ended]
        self.log: list[str] = []

    def read(self, fd: int, _size: int) -> bytes:
        assert fd == MASTER
        self.log.append("read")
        data = self.reads.pop(0)
        if data is None:
            raise BlockingIOError
        return data

    def waitpid(self, pid: int, flags: int) -> tuple[int, int]:
        assert (pid, flags) == (CHILD, os.WNOHANG)
        self.log.append("wait")
        reaped = self.ended.pop(0)
        if reaped is None:
            raise ChildProcessError
        return reaped, 0

    def close(self, fd: int) -> None:
        self.log.append(f"close {fd}")


@pytest.mark.parametrize(
    ("reads", "ended", "data", "log", "slave", "child", "connected"),
    [
        ([b"hi"], [], b"hi", ["read"], SLAVE, CHILD, True),
        ([None], [0], b"", ["read", "wait"], SLAVE, CHILD, True),
        # Written between the read that found nothing and the end.
        ([None, b"hi"], [CHILD], b"hi", ["read", "wait", "read"], SLAVE, None, True),
        ([None, None, b""], [CHILD], b"", ["read", "wait", "read", "close 72", "read"], None, None, False),
        ([None, None, b""], [None], b"", ["read", "wait", "read", "close 72", "read"], None, None, False),
        # Somebody else still has the terminal open, and may write.
        ([None, None, None], [CHILD], b"", ["read", "wait", "read", "close 72", "read"], None, None, True),
        ([None, None, b"yo"], [CHILD], b"yo", ["read", "wait", "read", "close 72", "read"], None, None, True),
    ],
)
def test_the_terminal_ends_after_its_last_output(
    reads: list[bytes | None],
    ended: list[int | None],
    data: bytes,
    log: list[str],
    slave: int | None,
    child: int | None,
    connected: bool,
) -> None:
    connector, terminal = make_connector(), _Terminal(reads, ended)
    connector._master_fd, connector._slave_fd, connector._child_pid = MASTER, SLAVE, CHILD
    connector._connected = True
    with patch.multiple(
        "provide.uterm.pty.connector.os", read=terminal.read, waitpid=terminal.waitpid, close=terminal.close
    ):
        assert connector._read_master() == data
    assert terminal.log == log
    assert (connector._slave_fd, connector._child_pid) == (slave, child)
    assert connector.is_connected() is connected


def test_a_background_writer_can_only_extend_the_session_for_two_seconds() -> None:
    connector, terminal = make_connector(), _Terminal([None, None, None, b"late"], [CHILD])
    connector._master_fd, connector._slave_fd, connector._child_pid = MASTER, SLAVE, CHILD
    connector._connected = True
    with (
        patch.multiple(
            "provide.uterm.pty.connector.os", read=terminal.read, waitpid=terminal.waitpid, close=terminal.close
        ),
        patch("provide.uterm.pty.connector.time.monotonic", side_effect=[40.0, 41.99, 42.0]),
    ):
        assert connector._read_master() == b""
        assert connector._read_master() == b"late"
        assert connector.is_connected()
        assert connector._read_master() == b""
        assert connector.is_connected() is False


def test_a_terminal_that_the_server_has_let_go_is_only_read() -> None:
    connector, terminal = make_connector(), _Terminal([None, None], [])
    connector._master_fd, connector._child_pid = MASTER, CHILD
    with patch.multiple("provide.uterm.pty.connector.os", read=terminal.read, waitpid=terminal.waitpid):
        assert connector._read_master() == b""
    assert terminal.log == ["read"]


@pytest.mark.parametrize("child", [None, CHILD])
async def test_stop_waits_for_the_child_then_closes_the_master_before_the_slave(child: int | None) -> None:
    connector, terminal = make_connector(), _Terminal([], [CHILD])
    connector._master_fd, connector._slave_fd, connector._child_pid = MASTER, SLAVE, child
    with (
        patch.multiple("provide.uterm.pty.connector.os", waitpid=terminal.waitpid, close=terminal.close),
        patch("provide.uterm.pty.connector.os.kill"),
    ):
        await connector.stop()
    assert terminal.log == [*(["wait"] if child else []), "close 71", "close 72"]
    assert (connector._master_fd, connector._slave_fd) == (None, None)


def test_a_descriptor_that_is_closed_already_is_fine() -> None:
    connector = make_connector()
    connector._slave_fd = SLAVE
    with patch("provide.uterm.pty.connector.os.close", side_effect=OSError):
        connector._close_slave()
    assert connector._slave_fd is None
