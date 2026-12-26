#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The other sides that a hosted session connects to.

Each is a small real one on an address that the operating system chose, and all
of them say the same: :data:`GREETING` to whoever connects, :data:`ANSWER` when
:data:`QUESTION` is typed, and :data:`LAST_WORDS` when :data:`GOODBYE` is, with
which they end. A session that shows them reached its other side in both
directions, whatever its type.
"""

from __future__ import annotations

import asyncio
import contextlib
import socket
import struct
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from collections.abc import AsyncIterator, Awaitable, Callable

GREETING: Final = "the other side is here"
QUESTION: Final = "ping"
ANSWER: Final = "heard a ping"
GOODBYE: Final = "bye"
LAST_WORDS: Final = "these are the last words"

#: The file that says that somebody gave the SSH server a name.
LOGGED_IN: Final = "logged-in"

_HOST: Final = "127.0.0.1"
_LATE_S: Final = 1.0
_NEW_LINE: Final = "\r\n"
#: The channel of the capture wire that carries what a program wrote.
_CAPTURED_OUTPUT: Final = 0x01


class _Talk:
    """What one other side says to what it hears, however that is cut up."""

    def __init__(self, say: Callable[[str], Awaitable[None]]) -> None:
        self._say = say
        self._heard = ""

    async def greet(self) -> None:
        await self._say(GREETING + _NEW_LINE)

    async def hears(self, typed: bytes) -> bool:
        """Answer *typed*. Whether the talk goes on."""
        self._heard += typed.decode("latin-1")
        if GOODBYE in self._heard:
            await self._say(LAST_WORDS + _NEW_LINE)
            return False
        if QUESTION in self._heard:
            self._heard = ""
            await self._say(ANSWER + _NEW_LINE)
        return True


async def _over_streams(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    async def say(text: str) -> None:
        writer.write(text.encode())
        await writer.drain()

    talk = _Talk(say)
    with contextlib.suppress(OSError):
        await talk.greet()
        while (typed := await reader.read(1024)) and await talk.hears(typed):
            pass
    writer.close()


@contextlib.asynccontextmanager
async def telnet(_folder: Path) -> AsyncIterator[dict[str, Any]]:
    """A server that speaks plain text over TCP."""
    server = await asyncio.start_server(_over_streams, _HOST, 0)
    async with server:
        host, port = server.sockets[0].getsockname()
        yield {"host": host, "port": port}


@contextlib.asynccontextmanager
async def telnet_late(_folder: Path) -> AsyncIterator[dict[str, Any]]:
    """The same, and nobody listens there for the first second."""
    with socket.socket() as finder:
        finder.bind((_HOST, 0))
        host, port = finder.getsockname()

    async def comes() -> None:
        await asyncio.sleep(_LATE_S)
        async with await asyncio.start_server(_over_streams, host, port) as server:
            await server.serve_forever()

    coming = asyncio.create_task(comes())
    try:
        yield {"host": host, "port": port}
    finally:
        coming.cancel()
        # What kept it from listening is the harness's fault, and not the server's.
        with contextlib.suppress(asyncio.CancelledError):
            await coming


@contextlib.asynccontextmanager
async def ssh(folder: Path) -> AsyncIterator[dict[str, Any]]:
    """An SSH server that knows one user, and the file that knows the server."""
    import asyncssh

    class OneUser(asyncssh.SSHServer):
        def begin_auth(self, _username: str) -> bool:
            (folder / LOGGED_IN).touch()
            return True

        def password_auth_supported(self) -> bool:
            return True

        def validate_password(self, username: str, password: str) -> bool:
            return (username, password) == ("ada", "of the other side")

    async def program(process: Any) -> None:
        async def say(text: str) -> None:
            process.stdout.write(text.encode())

        talk = _Talk(say)
        await talk.greet()
        while (typed := await process.stdin.read(1024)) and await talk.hears(typed):
            pass
        process.exit(0)

    key = asyncssh.generate_private_key("ssh-ed25519")
    server = await asyncssh.create_server(
        OneUser, _HOST, 0, server_host_keys=[key], process_factory=program, encoding=None, line_editor=False
    )
    async with server:
        port = server.get_port()
        known = folder / "known_hosts"
        known.write_text(f"[{_HOST}]:{port} {key.export_public_key().decode()}")
        yield {
            "host": _HOST,
            "port": port,
            "username": "ada",
            "password": "of the other side",  # pragma: allowlist secret
            "known_hosts": str(known),
        }


@contextlib.asynccontextmanager
async def ssh_revoked(folder: Path) -> AsyncIterator[dict[str, Any]]:
    """The same, with a key that was good for this host and is revoked for all."""
    async with ssh(folder) as connector_config:
        known = Path(connector_config["known_hosts"])
        trusted = known.read_text().rstrip()
        known.write_text(f"{trusted}\n@revoked * {trusted.partition(' ')[2]}\n")
        yield connector_config


@contextlib.asynccontextmanager
async def websocket(_folder: Path) -> AsyncIterator[dict[str, Any]]:
    """A WebSocket server that sends and takes text."""
    import websockets

    async def talking(ws: Any) -> None:
        talk = _Talk(ws.send)
        await talk.greet()
        async for typed in ws:
            if not await talk.hears(typed.encode() if isinstance(typed, str) else typed):
                return

    async with websockets.serve(talking, _HOST, 0) as server:
        host, port = next(iter(server.sockets)).getsockname()
        yield {"url": f"ws://{host}:{port}/"}


@contextlib.asynccontextmanager
async def program(_folder: Path) -> AsyncIterator[dict[str, Any]]:
    """A program for the server to start: nothing listens here."""
    script = (
        f"echo '{GREETING}'; while read -r typed; do case $typed in "
        f"*{QUESTION}*) echo '{ANSWER}';; *{GOODBYE}*) echo '{LAST_WORDS}'; exit 0;; esac; done"
    )
    yield {"command": "/bin/sh", "args": ["-c", script]}


@contextlib.asynccontextmanager
async def captured(folder: Path) -> AsyncIterator[dict[str, Any]]:
    """Programs, one after the other, whose output a shim sends and whose keys come over a socket of its own."""
    capture, keys = folder / "c.sock", folder / "k.sock"
    typed: asyncio.Queue[bytes] = asyncio.Queue()

    async def on_keys(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        while some := await reader.read(1024):
            typed.put_nowait(some)
        writer.close()

    async def shim() -> None:
        while not capture.exists():
            await asyncio.sleep(0.02)
        while True:
            await one_program()
            await asyncio.sleep(_LATE_S)

    async def one_program() -> None:
        _reader, writer = await asyncio.open_unix_connection(str(capture))

        async def say(text: str) -> None:
            writer.write(struct.pack(">BI", _CAPTURED_OUTPUT, len(text)) + text.encode())
            await writer.drain()

        talk = _Talk(say)
        await talk.greet()
        while await talk.hears(await typed.get()):
            pass
        writer.close()

    server = await asyncio.start_unix_server(on_keys, str(keys))
    async with server:
        running = asyncio.create_task(shim())
        try:
            yield {"socket_path": str(capture), "stdin_socket_path": str(keys)}
        finally:
            running.cancel()
            with contextlib.suppress(asyncio.CancelledError, OSError):
                await running


@contextlib.asynccontextmanager
async def nobody(_folder: Path) -> AsyncIterator[dict[str, Any]]:
    """None: the connector is all there is."""
    yield {}


#: The other sides by what the contract calls them, which is mostly the connector type.
OTHER_SIDES: Final = {
    "shell": nobody,
    "ushell": nobody,
    "telnet": telnet,
    "telnet_late": telnet_late,
    "ssh": ssh,
    "ssh_revoked": ssh_revoked,
    "websocket": websocket,
    "pty": program,
    "pty_capture": captured,
}
