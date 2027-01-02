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
from provide.uterm._worker_terminal import WorkerTerminal
from provide.uterm.overlay import LocalOverlay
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


class LocalAttachment:
    """Translate split local socket frames into display bytes and prompt replies."""

    def __init__(self) -> None:
        self._pending = b""
        self._overlay: LocalOverlay | None = None
        self._id = 0
        self._replied = False

    def display(self, data: bytes) -> bytes:
        """Decode terminal output and draw any prompt without exposing protocol frames."""
        data = self._pending + data
        self._pending = b""
        output = bytearray()
        i = 0
        while (at := data.find(b"\x1d", i)) >= 0:
            output.extend(data[i:at])
            i = at
            if len(data) - i < 2:
                break
            op = data[i + 1]
            if op == 0x1D:
                output.append(op)
                i += 2
                continue
            if op not in (0x45, 0x50):
                raise ValueError("invalid local frame")
            if len(data) - i < 6:
                break
            number = struct.unpack_from("!I", data, i + 2)[0]
            if op == 0x45:
                if self._overlay is None or number != self._id:
                    raise ValueError("invalid local prompt end")
                self.close()
                i += 6
                continue
            if len(data) - i < 10:
                break
            cols, length = struct.unpack_from("!HH", data, i + 6)
            if self._overlay is not None or not 2 <= cols <= 512 or not 1 <= length <= 2048:
                raise ValueError("invalid local prompt")
            if len(data) - i < 10 + length:
                break
            self._overlay = LocalOverlay(data[i + 10 : i + 10 + length].decode(), cols)
            self._id = number
            self._replied = False
            output.extend(self._overlay.draw().encode())
            i += 10 + length
        else:
            output.extend(data[i:])
            return bytes(output)
        self._pending = data[i:]
        return bytes(output)

    def reply(self, keys: bytes) -> bytes | None:
        """Return None for regular input, otherwise consume the whole read and return any reply."""
        if self._overlay is None:
            return None
        if self._replied:
            return b""
        event = self._overlay.feed(keys)
        if event.kind == "pending":
            return b""
        self._replied = True
        key = (event.key or "").encode()
        return b"\x1dK" + struct.pack("!IB", self._id, len(key)) + key

    def close(self) -> None:
        """Discard overlay state on prompt end or disconnect."""
        if self._overlay:
            self._overlay.restore("")
            self._overlay = None
        self._pending = b""


class _RemoteSession:
    """Expose only the filtered emulator to the hub's snapshot responder."""

    def __init__(self, worker: PersistentWorker, emulator: WorkerTerminal) -> None:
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
        foreground: str | None = None,
        background: str | None = None,
        cwd: str | Path | None = None,
        env: Mapping[str, str] | None = None,
        remote_filter: Callable[[str], str] | None = None,
        on_attachment: Callable[[bool], None] | None = None,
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
        self._on_attachment = on_attachment
        self._prompt: tuple[int, LocalOverlay, asyncio.Future[str | None]] | None = None
        self._prompt_id = 0
        self.exit_code: int | None = None
        self._command = command.copy()
        self._pty: SpawnedPty | None = None
        self._started = False
        self.emulator = WorkerTerminal(cols, rows, foreground=foreground, background=background)
        self._session = _RemoteSession(self, WorkerTerminal(cols, rows)) if remote_filter is not None else None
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

    @staticmethod
    def _paint(screen: WorkerTerminal) -> str:
        return (
            "\x1b[2J\x1b[0m\x1b[?6l\x1b[r\x1b[4l\x1b[?7h\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l"
            "\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?2004l\x1b[H" + screen.ansi_screen().replace("\n", "\r\n")
        )

    def remote_repaint(self) -> str:
        """A full ANSI redraw from the remote, possibly filtered, screen."""
        return self._paint(self.session.emulator)

    def _repaint(self) -> bytes:
        return self._paint(self.emulator).encode().replace(b"\x1d", b"\x1d\x1d")

    def _notify(self, attached: bool) -> None:
        if self._on_attachment:
            try:
                self._on_attachment(attached)
            except Exception as exc:
                asyncio.get_running_loop().call_exception_handler(
                    {"message": "worker attachment callback failed", "exception": exc}
                )

    async def prompt(self, label: str, timeout: float = 10.0) -> str | None:
        """Ask only the local viewer. Timeout, cancellation by the viewer or detach yields None."""
        if not 0 < timeout <= 86400:
            raise ValueError("invalid prompt timeout")
        cols = self.emulator.cols
        overlay = LocalOverlay(label, cols)
        if not self.attached or self._active is None:
            return None
        if self._prompt is not None:
            raise RuntimeError("a local prompt is already pending")
        self._prompt_id = (self._prompt_id + 1) & 0xFFFFFFFF
        result: asyncio.Future[str | None] = asyncio.get_running_loop().create_future()
        pending = self._prompt_id, overlay, result
        self._prompt = pending
        try:
            data = label.encode()
            self._active.write(b"\x1dP" + struct.pack("!IHH", self._prompt_id, cols, len(data)) + data)
            return await asyncio.wait_for(result, timeout)
        except TimeoutError:
            return None
        finally:
            if self._prompt is pending:
                self._finish_prompt(None)

    def _finish_prompt(self, key: str | None) -> None:
        if self._prompt is None:
            return
        number, overlay, result = self._prompt
        self._prompt = None
        overlay.cancel()
        if not result.done():
            result.set_result(key)
        if self._active and not self._active.is_closing():
            self._active.write(b"\x1dE" + struct.pack("!I", number) + self._repaint())

    def _reply(self, number: int, data: bytes) -> None:
        if self._prompt is not None and self._prompt[0] == number:
            key = self._prompt[1].feed(data).key
            self._finish_prompt(key if key and key.encode() == data else None)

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
            writer.write(self._repaint())
            self._notify(True)
            await writer.drain()
            pending = b""
            while data := await reader.read(4096):
                pending += data
                start = 0
                while (i := pending.find(b"\x1d", start)) >= 0:
                    if i > start and self._prompt is None:
                        await self._write(pending[start:i])
                    start = i
                    if len(pending) - i < 2:
                        break
                    if pending[i + 1] == 0x1D:
                        if self._prompt is None:
                            await self._write(b"\x1d")
                        start += 2
                    elif pending[i + 1] == 0x4B:
                        if len(pending) - i < 7:
                            break
                        number, length = struct.unpack_from("!IB", pending, i + 2)
                        if length > 4:
                            return
                        if len(pending) - i < 7 + length:
                            break
                        self._reply(number, pending[i + 7 : i + 7 + length])
                        start += 7 + length
                    elif pending[i + 1] == 0x52:
                        if len(pending) - i < 6:
                            break
                        await self.resize(*struct.unpack_from("!HH", pending, i + 2))
                        start += 6
                    else:
                        return
                else:
                    if start < len(pending) and self._prompt is None:
                        await self._write(pending[start:])
                    start = len(pending)
                pending = pending[start:]
        except (OSError, ValueError, RuntimeError):
            # A closed viewer or invalid frame ends only this attachment.
            return
        finally:
            self._active = None
            writer.close()
            self._finish_prompt(None)
            self._notify(False)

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
            text = decoder.decode(data)
            data, replies = self.emulator.consume(text)
            if replies:
                async with self._writes:
                    await pty.write(replies)
            raw = data
            if self._session and self._remote_filter is not None and text:
                filtered = _filtered(self._remote_filter, text)
                raw, _ = self._session.emulator.consume(filtered.decode())
            if self._watch and raw:
                self._watch(self.session.emulator.get_snapshot(), raw)
            local = self._active
            if local and not local.is_closing() and self._prompt is None:
                if local.transport.get_write_buffer_size() >= 524288:
                    local.transport.abort()
                else:
                    local.write(data.replace(b"\x1d", b"\x1d\x1d"))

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
                    self.exit_code = self._pty.exit_code
                    self._pty = None
                remove_same(self._path, original)
                remove_same(marker, original)
                if self._bridge:
                    await self._bridge.stop()
