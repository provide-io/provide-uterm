#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Fork-free mutation coverage for PTYConnector's UTF-8 decode + buffer-cap edges.

Companion to test_connector_mutation_mocked.py (split out for the 500-LOC gate).
These tests pin the codec/error-handler on the incremental decoder and the exact
buffer-truncation threshold — the surfaces whose ``# pragma: no mutate`` markers
were removed (L7 mutation-hygiene). Each drives poll_messages over a real
``os.pipe()`` with no child process, so they run under mutmut without forking.
"""

from __future__ import annotations

import os
from typing import Any
from unittest.mock import MagicMock, call, patch

import pytest

from provide.uterm.pty import connector as connector_module
from provide.uterm.pty.connector import PTYConnector


def _conn(**config: Any) -> PTYConnector:
    cfg = {"command": "/bin/echo", "args": []}
    cfg.update(config)
    return PTYConnector(session_id="s1", display_name="d", config=cfg)


def _connected(conn: PTYConnector, master_fd: int) -> None:
    conn._master_fd = master_fd
    conn._connected = True


async def test_poll_decodes_invalid_utf8_to_replacement_char() -> None:
    """An invalid UTF-8 byte decodes to U+FFFD via the ``errors='replace'`` handler.

    Pins both the codec name and the error handler on the incremental decoder:
    a mutant that swaps the handler to an unknown name ('XXreplaceXX'/'REPLACE')
    raises LookupError, and one that drops it to None raises UnicodeDecodeError —
    either way poll_messages raises here instead of yielding the replacement char.
    (The codec-name case flip 'utf-8'->'UTF-8' is a documented equivalent: the
    registry lookup is case-insensitive, so it cannot be distinguished.)
    """
    r, w = os.pipe()
    try:
        conn = _conn()
        _connected(conn, r)
        os.write(w, b"\xff")  # 0xff is never a valid UTF-8 start byte
        out = await conn.poll_messages()
        assert conn._buffer == "�"
        assert out and out[0]["screen"] == "�"
    finally:
        os.close(w)
        os.close(r)


async def test_poll_truncates_buffer_at_exactly_one_over_cap() -> None:
    """A buffer exactly one char over the 32768 cap is truncated back to 32768.

    Pins the threshold literal against an off-by-one: a ``> 32769`` mutant leaves
    the buffer at 32769 (32769 is not > 32769), so asserting the post-truncation
    length is exactly 32768 kills it.
    """
    r, w = os.pipe()
    try:
        conn = _conn()
        _connected(conn, r)
        conn._buffer = "x" * 32767
        os.write(w, b"yy")  # 32767 + 2 = 32769 > 32768 → truncated back to 32768
        await conn.poll_messages()
        assert len(conn._buffer) == 32768
        assert conn._buffer.endswith("yy")
    finally:
        os.close(w)
        os.close(r)


def _writes(monkeypatch: pytest.MonkeyPatch, *results: Any) -> MagicMock:
    """``os.write`` that answers with *results* in turn. One call more is an error, not a loop without end."""
    write = MagicMock(side_effect=[*results, AssertionError("written again")])
    monkeypatch.setattr(connector_module.os, "write", write)
    return write


async def test_what_the_terminal_does_not_take_waits(monkeypatch: pytest.MonkeyPatch) -> None:
    write = _writes(monkeypatch, 2, BlockingIOError())
    conn = _conn()
    _connected(conn, 7)
    await conn.handle_input("héy")
    assert write.call_args_list == [call(7, "héy".encode()), call(7, b"\xa9y")]
    assert bytes(conn._input) == b"\xa9y"
    assert conn.is_connected()

    write = _writes(monkeypatch, 2)
    conn._flow_paused = True
    await conn.poll_messages()
    assert write.call_args_list == [call(7, b"\xa9y")]
    assert not conn._input


async def test_input_that_has_to_wait_is_no_output(monkeypatch: pytest.MonkeyPatch) -> None:
    _writes(monkeypatch, BlockingIOError())
    conn = _conn()
    _connected(conn, 7)
    conn._input += b"x"
    conn._flow_paused = True
    assert await conn.poll_messages() == []
    assert conn.is_connected()


@pytest.mark.parametrize(("error", "connected"), [(BlockingIOError(), True), (OSError(5, "gone"), False)])
def test_a_terminal_that_cannot_be_read_has_nothing_to_say(
    monkeypatch: pytest.MonkeyPatch, error: OSError, connected: bool
) -> None:
    monkeypatch.setattr(connector_module.os, "read", MagicMock(side_effect=error))
    conn = _conn()
    _connected(conn, 7)
    assert conn._read_available() == b""
    assert conn.is_connected() is connected


@pytest.mark.parametrize(("left", "took"), [([], False), ([b"last ", b"words"], True)])
def test_a_write_that_finds_the_program_gone_says_whether_it_had_said_more(
    monkeypatch: pytest.MonkeyPatch, left: list[bytes], took: bool
) -> None:
    _writes(monkeypatch, OSError(5, "gone"))
    # One read more than there is to have is an error, not a loop without end.
    reads = MagicMock(side_effect=[*left, OSError(5, "gone"), AssertionError("read again")])
    monkeypatch.setattr(connector_module.os, "read", reads)
    conn = _conn()
    _connected(conn, 7)
    conn._input += b"x"
    assert conn._write_input() is took
    assert conn._buffer == b"".join(left).decode()
    assert not conn.is_connected()


async def test_nothing_is_written_to_a_program_that_has_ended(monkeypatch: pytest.MonkeyPatch) -> None:
    write = _writes(monkeypatch, OSError(5, "gone"))
    conn = _conn()
    _connected(conn, 7)
    await conn.handle_input("x")
    assert write.call_count == 1
    assert not conn.is_connected()
    await conn.poll_messages()
    assert write.call_count == 1


async def test_input_without_end_is_dropped_and_said(monkeypatch: pytest.MonkeyPatch) -> None:
    logger = MagicMock()
    monkeypatch.setattr(connector_module, "logger", logger)
    write = _writes(monkeypatch, BlockingIOError())
    conn = _conn()
    _connected(conn, 7)
    most = "x" * connector_module._MAX_WAITING_INPUT
    await conn.handle_input(most)
    logger.warning.assert_not_called()
    await conn.handle_input("é")
    assert logger.warning.call_args_list == [call("pty_input_dropped session_id=%s bytes=%d", "s1", 2)]
    assert len(conn._input) == len(most)
    assert write.call_count == 1


@pytest.mark.parametrize(
    ("answer", "ended"),
    [((0, 0), False), ((41, 0), True), (ChildProcessError(), True)],
    ids=["runs", "ended", "reaped"],
)
def test_whether_the_child_has_ended(monkeypatch: pytest.MonkeyPatch, answer: Any, ended: bool) -> None:
    waitpid = MagicMock(side_effect=[answer])
    monkeypatch.setattr(connector_module.os, "waitpid", waitpid)
    conn = _conn()
    conn._child_pid = 41
    assert conn._child_has_ended() is ended
    waitpid.assert_called_once_with(41, os.WNOHANG)
    assert conn._child_pid == (None if ended else 41)


def test_a_child_that_was_reaped_has_ended(monkeypatch: pytest.MonkeyPatch) -> None:
    """Its last output may take several reads, and its pid is no longer its own."""
    waitpid = MagicMock()
    monkeypatch.setattr(connector_module.os, "waitpid", waitpid)
    assert _conn()._child_has_ended()
    waitpid.assert_not_called()


def test_the_child_takes_the_terminal_it_was_given() -> None:
    """Every call of the child after the fork, up to the program, in its order."""
    conn = _conn(command="/bin/echo", args=["a"])
    said = MagicMock()
    with (
        patch.object(connector_module, "os", said),
        patch.object(connector_module.fcntl, "ioctl", said.ioctl),
    ):
        conn._child_exec(3, 4, None, {"PATH": "/bin"}, 9)
    assert said.mock_calls == [
        call.close(3),
        call.setsid(),
        call.ioctl(4, connector_module.termios.TIOCSCTTY, 0),
        call.dup2(4, 0),
        call.dup2(4, 1),
        call.dup2(4, 2),
        call.close(4),
        call.execve("/bin/echo", ["/bin/echo", "a"], {"PATH": "/bin"}),
        call._exit(127),
    ]
