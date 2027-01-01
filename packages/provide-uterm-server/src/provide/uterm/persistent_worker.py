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
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

from provide.uterm._worker_socket import owner_path, recover, remove_same
from provide.uterm.emulator import TerminalEmulator
from provide.uterm.server.bridge.worker_link import TermBridge

if TYPE_CHECKING:
    from collections.abc import Callable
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


class PersistentWorker:
    """A single program which remains live across reconnects. Cancel run() to stop."""

    def __init__(
        self, worker_id: str, socket: Path, command: list[str], *, server: str | None = None, token: str | None = None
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
        self._command = command.copy()
        self._pty: SpawnedPty | None = None
        self._started = False
        self.emulator = TerminalEmulator(cols=80, rows=24, receive_encoding="utf-8")
        self._watch: Callable[[dict[str, Any], bytes], None] | None = None
        self._bridge = (
            TermBridge(self, worker_id, server, encoding="utf-8", bearer_token=token, announce_hijack=True)
            if server
            else None
        )
        self._active: asyncio.StreamWriter | None = None
        self._writes = asyncio.Lock()

    @property
    def session(self) -> PersistentWorker:
        return self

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

    async def send(self, data: str) -> None:
        raw = data.encode("utf-8")
        if len(raw) > 65536:
            raise ValueError("input too large")
        await self._write(raw)

    async def set_size(self, cols: int, rows: int) -> None:
        if type(cols) is not int or type(rows) is not int or not (1 <= cols <= 512 and 1 <= rows <= 256):
            raise ValueError("invalid terminal size")
        if self._pty:
            self._pty.resize(cols, rows)
            self.emulator.resize(cols, rows)

    async def _local(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        if self._active is not None or not self._pty:
            writer.close()
            return
        self._active = writer
        try:
            repaint = self.emulator.ansi_screen().replace("\n", "\r\n")
            writer.write(("\x1b[2J\x1b[H" + repaint).encode())
            await writer.drain()
            while data := await reader.read(4096):
                await self._write(data)
        except OSError:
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
            if self._watch and (text := decoder.decode(data)):
                self._watch({}, text.encode())
            local = self._active
            if local and not local.is_closing():
                if local.transport.get_write_buffer_size() >= 524288:
                    local.transport.abort()
                else:
                    local.write(data)

    async def run(self) -> None:
        """Serve one PTY until EOF or cancellation. Recover only a marked worker socket left after a crash."""
        import socket

        from provide.uterm.tunnel.pty_capture import spawn_pty

        if self._started:
            raise RuntimeError("worker already started")
        _check(self._path)
        self._started = True
        recover(self._path)
        marker = owner_path(self._path)
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(os.fspath(self._path))
            original = self._path.lstat()
            try:
                self._path.chmod(0o600)
                marker.hardlink_to(self._path)
                self._pty = spawn_pty(self._command)
                self._pty.resize(80, 24)
                if self._bridge:
                    self._bridge.attach_session()
                    await self._bridge.start()
                async with await asyncio.start_unix_server(self._local, sock=listener, backlog=4):
                    await self._output(self._pty)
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
