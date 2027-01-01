#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""PTY capture for tunnel sharing."""

from __future__ import annotations

import asyncio
import concurrent.futures
import fcntl
import io
import os
import pty
import signal
import struct
import subprocess  # nosec B404  # starts what the person who shares names
import sys
import termios
import threading
import tty
import typing
from contextlib import suppress
from dataclasses import dataclass, field
from functools import partial
from typing import cast


def _get_term_size(fd: int) -> tuple[int, int]:
    """Return (cols, rows) for *fd*, falling back to (80, 24)."""
    try:
        packed = fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\x00" * 8)
        rows, cols = struct.unpack("HHHH", packed)[:2]
        if cols > 0 and rows > 0:
            return cols, rows
    except (OSError, ValueError):
        # Not a TTY or ioctl unsupported: fall back to the default 80x24 below.
        pass
    return 80, 24


def _set_term_size(fd: int, cols: int, rows: int) -> None:
    """Set the terminal size on *fd*."""
    packed = struct.pack("HHHH", rows, cols, 0, 0)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, packed)


_CTRL_C = b"\x03"

_Outcome = typing.TypeVar("_Outcome")


async def _in_own_thread(call: typing.Callable[[], _Outcome]) -> _Outcome:
    """What *call* comes to, in a thread that nobody has to wait for.

    A terminal is read until somebody types. The threads of the loop's executor
    are waited for when the loop ends, which would put that off just as long.
    """
    outcome: concurrent.futures.Future[_Outcome] = concurrent.futures.Future()

    def run() -> None:
        # Whoever asked may have gone.
        with suppress(concurrent.futures.InvalidStateError):
            try:
                result = call()
            except Exception as exc:
                outcome.set_exception(exc)
            else:
                outcome.set_result(result)

    threading.Thread(target=run, name="uterm-terminal", daemon=True).start()
    return await asyncio.wrap_future(outcome)


@dataclass
class SpawnedPty:
    """A spawned PTY child process."""

    master_fd: int
    child_pid: int
    #: The child's end of the terminal, open here too until the child is gone.
    slave: io.FileIO | None = field(default=None, repr=False)
    _child: subprocess.Popen[bytes] | None = field(default=None, repr=False)
    _closed: bool = field(default=False, repr=False)

    @property
    def exit_code(self) -> int | None:
        """Exit code or 128 plus the terminating signal once reaped."""
        code = self._child.poll() if self._child is not None else None
        return 128 - code if code is not None and code < 0 else code

    @property
    def closed(self) -> bool:
        return self._closed

    def __post_init__(self) -> None:
        # Nothing waits inside a call on it: macOS does not close a terminal
        # before such a call is over, however long that takes.
        os.set_blocking(self.master_fd, False)

    async def read(self, size: int = 4096) -> bytes:
        """Read up to *size* bytes from the PTY master."""
        loop = asyncio.get_running_loop()
        while True:
            try:
                return os.read(self.master_fd, size)
            except BlockingIOError:
                await self._until_ready(loop.add_reader, loop.remove_reader)

    async def write(self, data: bytes) -> None:
        """Write *data* to the PTY master."""
        loop = asyncio.get_running_loop()
        while data:
            try:
                data = data[os.write(self.master_fd, data) :]
            except BlockingIOError:
                await self._until_ready(loop.add_writer, loop.remove_writer)

    async def _until_ready(self, watch: typing.Callable[..., None], forget: typing.Callable[[int], bool]) -> None:
        ready = asyncio.Event()
        watch(self.master_fd, ready.set)
        try:
            await ready.wait()
        finally:
            forget(self.master_fd)

    def resize(self, cols: int, rows: int) -> None:
        """Set the PTY window size. No-op if already closed."""
        if self._closed:
            return
        _set_term_size(self.master_fd, cols, rows)

    def term_size(self) -> tuple[int, int]:
        """Return current (cols, rows)."""
        return _get_term_size(self.master_fd)

    def close(self) -> None:
        """Close the master fd and reap the child. Idempotent."""
        if self._closed:
            return
        self._closed = True
        with suppress(OSError):
            os.close(self.master_fd)
        if self.slave is not None:
            self.slave.close()
        if self._child is None:
            with suppress(ChildProcessError):
                os.waitpid(self.child_pid, os.WNOHANG)


def spawn_pty(
    cmd: list[str] | None = None,
    *,
    size: tuple[int, int] | None = None,
    cwd: str | None = None,
    env: dict[str, str] | None = None,
) -> SpawnedPty:
    """Spawn a child process in a new PTY.

    *cmd* defaults to the user's ``$SHELL``.
    """
    if cmd is None:
        cmd = [os.environ.get("SHELL", "/bin/sh")]

    master_fd, slave_fd = pty.openpty()
    slave = io.FileIO(slave_fd, "r+")
    try:
        if size is not None:
            _set_term_size(slave_fd, *size)
        child = subprocess.Popen(  # nosec B603  # the person who shares names it
            cmd, stdin=slave, stdout=slave, stderr=slave, preexec_fn=partial(os.login_tty, slave_fd), cwd=cwd, env=env
        )
    except BaseException:
        os.close(master_fd)
        slave.close()
        raise
    threading.Thread(target=_let_go_after, args=(child, slave), name="uterm-pty", daemon=True).start()
    return SpawnedPty(master_fd=master_fd, child_pid=child.pid, slave=slave, _child=child)


def _let_go_after(child: subprocess.Popen[bytes], slave: io.FileIO) -> None:
    """Close *slave* once *child* is gone, which ends the reading of its output.

    macOS drops the last output of a program 0.6 s after its end when nobody has
    read it and nobody else has the terminal open.
    """
    child.wait()
    slave.close()


@dataclass
class TtyProxy:
    """Raw-mode proxy on the local TTY (stdin/stdout)."""

    _fd: int | None = field(default=None, repr=False)
    _old_attrs: list[object] | None = field(default=None, repr=False)
    _active: bool = field(default=False, repr=False)
    _ended: bool = field(default=False, repr=False)

    @property
    def active(self) -> bool:
        return self._active

    def start(self) -> tuple[int, int]:
        """Enter raw mode on stdin. Returns (cols, rows). Raises OSError if not a TTY."""
        fd = sys.stdin.fileno()
        if not os.isatty(fd):
            raise OSError("stdin is not a TTY")
        self._fd = fd
        self._old_attrs = termios.tcgetattr(fd)
        tty.setraw(fd)
        self._active = True
        return _get_term_size(fd)

    async def read(self, size: int = 4096) -> bytes:
        """Read from stdin, up to Ctrl+C: that ends it, and nothing after it is read.

        In raw mode it is a key like any other, which nobody else acts on.
        """
        if self._ended:
            return b""
        fd = self._fd
        if fd is None:
            msg = "stdin is not active"
            raise OSError(msg)
        typed, ctrl_c, _ = (await _in_own_thread(lambda: os.read(fd, size))).partition(_CTRL_C)
        self._ended = bool(ctrl_c)
        return typed

    async def write_local(self, data: bytes) -> None:
        """Write to stdout, where it is seen at once."""

        def show() -> None:
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()

        await _in_own_thread(show)

    def term_size(self) -> tuple[int, int]:
        """Return current (cols, rows) of the local TTY."""
        if self._fd is not None:
            return _get_term_size(self._fd)
        return 80, 24

    def close(self) -> None:
        """Restore original TTY attributes. Safe to call when not active."""
        if not self._active:
            return
        self._active = False
        if self._fd is not None and self._old_attrs is not None:
            with suppress(OSError, termios.error):
                termios.tcsetattr(self._fd, termios.TCSAFLUSH, cast("list[int | list[bytes]]", self._old_attrs))


def install_sigwinch_handler(callback: typing.Callable[[], object]) -> signal.Handlers:
    """Install a SIGWINCH handler that calls *callback* with no arguments.

    Returns the previous handler.
    """
    return cast(
        "signal.Handlers",
        signal.signal(
            signal.SIGWINCH,
            lambda _signum, _frame: callback(),
        ),
    )
