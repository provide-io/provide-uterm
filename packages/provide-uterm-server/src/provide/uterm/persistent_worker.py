#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Persistent local terminal with optional hub mirroring. Unix only."""

from __future__ import annotations

import asyncio
import codecs
import errno
import os
import re
import stat
import struct
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

from provide.uterm._worker_socket import owner_path, recover, remove_same
from provide.uterm.emulator import TerminalEmulator
from provide.uterm.server.bridge.worker_link import TermBridge

if TYPE_CHECKING:
    from collections.abc import Callable, Mapping
    from pathlib import Path

    from provide.uterm.tunnel.pty_capture import SpawnedPty


def _check(path: Path) -> None:
    if os.name != "posix":
        raise OSError("local workers require Unix")
    if not path.is_absolute() or not path.name or len(os.fsencode(path)) > 100:
        raise ValueError("expected absolute socket path of at most 100 bytes")
    parent = path.parent.lstat()
    if not stat.S_ISDIR(parent.st_mode) or parent.st_uid != os.geteuid() or parent.st_mode & 0o077:
        raise ValueError("worker socket requires a private directory owned by this user")


async def attach(path: Path) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
    """Connect directly. Closing the writer detaches without stopping the program."""
    _check(path)
    info = path.lstat()
    if not stat.S_ISSOCK(info.st_mode) or stat.S_IMODE(info.st_mode) != 0o600 or info.st_uid != os.geteuid():
        raise ValueError("expected a private worker socket")
    return await asyncio.open_unix_connection(path)


def _size(cols: int, rows: int) -> None:
    if type(cols) is not int or type(rows) is not int or not (1 <= cols <= 512 and 1 <= rows <= 256):
        raise ValueError("invalid terminal size")


def resize_frame(cols: int, rows: int) -> bytes:
    """Encode a local attachment resize. Double literal 0x1d in input data."""
    _size(cols, rows)
    return struct.pack("!BBHH", 0x1D, 0x52, cols, rows)


def _filtered(fn: Callable[[str], str], text: str) -> bytes:
    try:
        result = fn(text)
        if isinstance(result, str) and len(result) <= 65536:
            raw = result.encode()
            if len(raw) <= 65536:
                return raw
    except Exception:
        # Never publish the original text on a hook failure.
        return b""
    return b""


class _RemoteSession:
    """Expose only the filtered emulator to the hub's snapshot responder."""

    def __init__(self, worker: PersistentWorker, emulator: TerminalEmulator) -> None:
        self.emulator = emulator
        self.add_watch = worker.add_watch
        self.send = worker.send
        self.set_size = worker.set_size


class PersistentWorker:
    """A single program which remains live across reconnects. Cancel run() to stop."""

    def __init__(
        self,
        worker_id: str,
        socket: Path,
        command: list[str],
        *,
        server: str | None = None,
        token: str | None = None,
        cols: int = 80,
        rows: int = 24,
        cwd: str | Path | None = None,
        env: Mapping[str, str] | None = None,
        remote_filter: Callable[[str], str] | None = None,
    ) -> None:
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}", worker_id):
            raise ValueError("invalid worker id")
        if (
            not command
            or not command[0]
            or len(command) > 4096
            or any("\0" in arg or len(os.fsencode(arg)) >= 131072 for arg in command)
        ):
            raise ValueError("invalid worker command")
        if server is not None:
            url = urlsplit(server)
            if (
                url.scheme not in {"http", "https", "ws", "wss"}
                or not url.hostname
                or url.username is not None
                or any(c.isspace() or c in "?@#\\" for c in server)
                or url.port == 0
            ):
                raise ValueError("invalid server URL")
        if token is not None and (not server or not token or not re.fullmatch(r"[!-~]{1,8192}", token)):
            raise ValueError("invalid worker token")
        _check(socket)
        self._path = socket
        _size(cols, rows)
        self._cwd = os.fspath(cwd) if cwd is not None else None
        if self._cwd is not None and (not self._cwd.startswith("/") or "\0" in self._cwd):
            raise ValueError("expected absolute working directory")
        self._env = dict(env or {})
        for key, value in self._env.items():
            if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", key) or "\0" in value:
                raise ValueError("invalid worker environment")
        self._stop = asyncio.Event()
        self._done = asyncio.Event()
        self._remote_filter = remote_filter
        self._command = command.copy()
        self._pty: SpawnedPty | None = None
        self._started = False
        self.emulator = TerminalEmulator(cols=cols, rows=rows, receive_encoding="utf-8")
        self._session = (
            _RemoteSession(self, TerminalEmulator(cols=cols, rows=rows, receive_encoding="utf-8"))
            if remote_filter is not None
            else None
        )
        self._watch: Callable[[dict[str, Any], bytes], None] | None = None
        self._bridge = (
            TermBridge(self, worker_id, server, encoding="utf-8", bearer_token=token, announce_hijack=True)
            if server
            else None
        )
        self._active: asyncio.StreamWriter | None = None
        self._writes = asyncio.Lock()

    @property
    def session(self) -> PersistentWorker | _RemoteSession:
        return self._session or self

    @property
    def attached(self) -> bool:
        """Whether an interactive local client is currently present."""
        return self._active is not None and not self._active.is_closing()

    def snapshot(self) -> dict[str, Any]:
        """Return the local screen independently of any attached client."""
        return self.emulator.get_snapshot()

    async def shutdown(self) -> None:
        """Stop the PTY and wait for the worker's socket cleanup."""
        if self._started:
            self._stop.set()
            await self._done.wait()

    async def set_hijacked(self, enabled: bool) -> None:
        """The hub gates remote input. This PTY has no automation to pause."""

    async def request_step(self) -> None:
        """No automation loop runs inside the worker."""

    def add_watch(self, fn: Callable[[dict[str, Any], bytes], None], *, interval_s: float) -> None:
        self._watch = fn

    async def _write(self, data: bytes) -> None:
        async with self._writes:
            if self._pty:
                await self._pty.write(data)

    async def send(self, data: str | bytes) -> None:
        raw = data.encode("utf-8") if isinstance(data, str) else data
        if self._pty is None:
            raise RuntimeError("worker is not running")
        if len(raw) > 65536:
            raise ValueError("input too large")
        await self._write(raw)

    async def set_size(self, cols: int, rows: int) -> None:
        await self.resize(cols, rows)

    async def resize(self, cols: int, rows: int) -> None:
        _size(cols, rows)
        if self._pty is None:
            raise RuntimeError("worker is not running")
        self._pty.resize(cols, rows)
        self.emulator.resize(cols, rows)
        if self._session:
            self._session.emulator.resize(cols, rows)

    async def _local(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        if self._active is not None or not self._pty:
            writer.close()
            return
        self._active = writer
        try:
            repaint = self.emulator.ansi_screen().replace("\n", "\r\n")
            writer.write(("\x1b[2J\x1b[H" + repaint).encode())
            await writer.drain()
            pending = b""
            while data := await reader.read(4096):
                pending += data
                start = 0
                while (i := pending.find(b"\x1d", start)) >= 0:
                    if i > start:
                        await self._write(pending[start:i])
                    start = i
                    if len(pending) - i < 2:
                        break
                    if pending[i + 1] == 0x1D:
                        await self._write(b"\x1d")
                        start += 2
                    elif pending[i + 1] == 0x52:
                        if len(pending) - i < 6:
                            break
                        await self.resize(*struct.unpack_from("!HH", pending, i + 2))
                        start += 6
                    else:
                        return
                else:
                    if start < len(pending):
                        await self._write(pending[start:])
                    start = len(pending)
                pending = pending[start:]
        except (OSError, ValueError, RuntimeError):
            pass
        finally:
            self._active = None
            writer.close()

    async def _output(self, pty: SpawnedPty) -> None:
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        while True:
            try:
                data = await pty.read(8192)
            except OSError as exc:
                if exc.errno == errno.EIO:
                    return
                raise
            if not data:
                return
            self.emulator.process(data)
            if text := decoder.decode(data):
                raw = _filtered(self._remote_filter, text) if self._remote_filter is not None else text.encode()
                if raw:
                    if self._session:
                        self._session.emulator.process(raw)
                    if self._watch:
                        self._watch(self.session.emulator.get_snapshot(), raw)
            local = self._active
            if local and not local.is_closing():
                if local.transport.get_write_buffer_size() >= 524288:
                    local.transport.abort()
                else:
                    local.write(data)

    async def run(self) -> None:
        """Serve one PTY until EOF or cancellation. Recover only a marked worker socket left after a crash."""
        if self._started:
            raise RuntimeError("worker already started")
        _check(self._path)
        self._started = True
        try:
            await self._serve()
        finally:
            self._done.set()

    async def _serve(self) -> None:
        import socket

        from provide.uterm.tunnel.pty_capture import spawn_pty

        recover(self._path)
        marker = owner_path(self._path)
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(os.fspath(self._path))
            original = self._path.lstat()
            try:
                self._path.chmod(0o600)
                marker.hardlink_to(self._path)
                self._pty = spawn_pty(
                    self._command,
                    size=(self.emulator.cols, self.emulator.rows),
                    cwd=self._cwd,
                    env={**os.environ, **self._env} if self._env else None,
                )
                if self._bridge:
                    self._bridge.attach_session()
                    await self._bridge.start()
                async with await asyncio.start_unix_server(self._local, sock=listener, backlog=4):
                    output = asyncio.create_task(self._output(self._pty))
                    stopped = asyncio.create_task(self._stop.wait())
                    try:
                        done, _ = await asyncio.wait((output, stopped), return_when=asyncio.FIRST_COMPLETED)
                        if output in done:
                            output.result()
                    finally:
                        output.cancel()
                        stopped.cancel()
                        if self._active:
                            self._active.transport.abort()
                        await asyncio.gather(output, stopped, return_exceptions=True)
            finally:
                if self._active:
                    self._active.close()
                if self._pty:
                    self._pty.close()
                    self._pty = None
                remove_same(self._path, original)
                remove_same(marker, original)
                if self._bridge:
                    await self._bridge.stop()
