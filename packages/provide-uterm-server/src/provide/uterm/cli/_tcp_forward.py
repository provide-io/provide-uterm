#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A local TCP port on the TCP channel of a tunnel.

The channel carries one stream and names no connection, so there is one at a
time and others wait for their turn. What arrives while there is none is for one
that has gone, and is not given to the next.
"""

from __future__ import annotations

import asyncio
from contextlib import suppress
from typing import TYPE_CHECKING

from provide.uterm.tunnel.protocol import CHANNEL_TCP, FLAG_EOF, decode_frame, encode_frame

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

#: How long the far end may be silent once the near one has said its last.
LINGER_S = 5.0
#: How long the near end may take over what it is sent.
WRITE_TIMEOUT_S = 30.0


class _Turn:
    """What the far end does to the connection whose turn it is."""

    def __init__(self, writer: asyncio.StreamWriter) -> None:
        self.writer = writer
        self.over = asyncio.Event()
        #: How long the far end may still be silent, when that matters.
        self.patience: asyncio.Timeout | None = None


class TcpForward:
    """The connections of a local port, one after the other.

    *send* and *recv* carry a message through the tunnel, and raise
    ``ConnectionError`` once it has ended.
    """

    def __init__(
        self,
        send: Callable[[bytes], Awaitable[None]],
        recv: Callable[[], Awaitable[bytes]],
        *,
        linger_s: float = LINGER_S,
        write_timeout_s: float = WRITE_TIMEOUT_S,
    ) -> None:
        self._send = send
        self._recv = recv
        self._linger_s = linger_s
        self._write_timeout_s = write_timeout_s
        self._free = asyncio.Lock()
        self._turn: _Turn | None = None
        self._open: set[asyncio.StreamWriter] = set()
        self._ended = False

    async def run(self) -> None:
        """Hand on what comes through the tunnel, until that ends. The connections end with it."""
        try:
            with suppress(ConnectionError):
                while True:
                    await self._take(await self._recv())
        finally:
            self._ended = True
            if self._turn is not None:
                self._turn.over.set()
            for writer in self._open:
                writer.transport.abort()

    async def _take(self, message: bytes) -> None:
        turn = self._turn
        if turn is None or turn.over.is_set() or len(message) < 2:
            return
        frame = decode_frame(message)
        if frame.channel != CHANNEL_TCP:
            return
        if frame.is_eof:
            turn.over.set()
            return
        self._be_patient(turn, None)
        turn.writer.write(frame.payload)
        try:
            async with asyncio.timeout(self._write_timeout_s):
                await turn.writer.drain()
        except TimeoutError:
            turn.writer.transport.abort()
        except ConnectionError:
            # It has gone, which the reading of it finds as well.
            pass
        self._be_patient(turn, self._linger_s)

    def _be_patient(self, turn: _Turn, seconds: float | None) -> None:
        if turn.patience is not None and not turn.patience.expired():
            turn.patience.reschedule(None if seconds is None else asyncio.get_running_loop().time() + seconds)

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Take a connection, once those before it are done."""
        self._open.add(writer)
        try:
            async with self._free:
                if not self._ended:
                    self._turn = _Turn(writer)
                    try:
                        await self._carry(reader, self._turn)
                    finally:
                        self._turn = None
            # What it was sent may still be on its way, which holds up nobody.
            writer.close()
            with suppress(OSError):
                async with asyncio.timeout(self._write_timeout_s):
                    await writer.wait_closed()
        finally:
            writer.transport.abort()
            self._open.discard(writer)

    async def _carry(self, reader: asyncio.StreamReader, turn: _Turn) -> None:
        """Send what the connection says, and then hear out the far end."""
        saying = asyncio.create_task(self._say(reader))
        over = asyncio.create_task(turn.over.wait())
        try:
            await asyncio.wait({saying, over}, return_when=asyncio.FIRST_COMPLETED)
            # One that the far end has ended says no more: the channel is the next one's.
            if turn.over.is_set():
                return
            await self._send(encode_frame(CHANNEL_TCP, b"", flags=FLAG_EOF))
            if not turn.writer.is_closing():
                async with asyncio.timeout(self._linger_s) as turn.patience:
                    await turn.over.wait()
        except (ConnectionError, TimeoutError):
            # The tunnel has ended, or the far end has nothing to say.
            pass
        finally:
            saying.cancel()
            over.cancel()

    async def _say(self, reader: asyncio.StreamReader) -> None:
        # It may break, or the tunnel may: both end what it says.
        with suppress(OSError):
            while data := await reader.read(4096):
                await self._send(encode_frame(CHANNEL_TCP, data))
