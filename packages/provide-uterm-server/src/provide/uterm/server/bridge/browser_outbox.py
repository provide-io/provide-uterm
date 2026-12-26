#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a browser is still to be sent, when it reads more slowly than its session prints.

A send waits for as long as the browser does not read, and whoever sends to a
session sends to every browser of it. So each browser has an outbox: a send that
does not go out at once is left to it, the frames after it wait there in order,
and nobody else notices.

While every browser of a session is well behind, whoever sends waits, so that a
program does not print faster than anybody can read. One that does not read at all
is not waited for.

The outbox has a bound. Past it the terminal output in it is dropped, and so is what
follows, until the browser reads again: then it is sent the last screen, and the
worker is asked for a new one. The other frames are kept, since nothing repeats
them. A browser that is behind by the bound with those alone, or reads nothing
for the time after which an idle connection ends, is closed; when it connects
again, it is told everything anew.
"""

from __future__ import annotations

import asyncio
import re
from collections import deque
from contextlib import suppress
from typing import TYPE_CHECKING, Any

from starlette.websockets import WebSocket, WebSocketDisconnect, WebSocketState

from provide.telemetry import get_logger
from provide.uterm.control_channel import DLE, STX

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

logger = get_logger(__name__)

#: How many characters may wait for one browser.
MAX_WAITING_CHARS = 1 << 20
#: With how many it is well behind.
FAR_BEHIND_CHARS = MAX_WAITING_CHARS // 4
CLOSE_TOO_SLOW = 1013
CLOSE_TOO_SLOW_REASON = "reading too slowly"

# How long a send is waited for before it is left to the outbox. One to a browser
# that keeps up is done at once.
_PATIENCE_S = 0.02
# How long a sender waits for browsers that are all well behind; then those that
# took nothing meanwhile are not reading. Less than the hub gives a send.
_HOLD_UP_S = 2.0
# How long what waits may take to go out before a close.
_LAST_WORDS_S = 1.0

_SNAPSHOT = re.compile(r'"type":\s*"snapshot"')


def _is_output(text: str) -> bool:
    """Whether a frame is terminal output, which the next screen makes up for."""
    # A quote within a string is escaped, so this is no text on the screen.
    return not text.startswith(DLE + STX) or _SNAPSHOT.search(text) is not None


class SessionPace:
    """The outboxes of one session, and whether to print more for them."""

    def __init__(self) -> None:
        self.outboxes: set[BrowserOutbox] = set()
        #: Set while a browser keeps up, or none is reading.
        self.go_on = asyncio.Event()
        self.go_on.set()

    def look(self) -> None:
        """Set ``go_on`` anew, after an outbox changed."""
        behind = {outbox.far_behind for outbox in self.outboxes if outbox.reading}
        if behind == {True}:
            self.go_on.clear()
        else:
            self.go_on.set()


class BrowserOutbox:
    """Sends to one browser; ``socket`` is the one to use in place of *websocket*.

    *last_screen* returns the frame of the last screen as this browser may see it,
    and *ask_for_screen* asks the worker for a new one.
    """

    # Output was dropped since the last screen.
    _missed = False
    _ended = False

    def __init__(
        self,
        websocket: WebSocket,
        pace: SessionPace,
        *,
        idle_limit_s: float,
        last_screen: Callable[[], Awaitable[str | None]],
        ask_for_screen: Callable[[], Awaitable[None]],
    ) -> None:
        self.socket = WebSocket(websocket.scope, websocket.receive, self._send)
        self._under = websocket
        self._idle_limit_s = idle_limit_s
        self._last_screen = last_screen
        self._ask_for_screen = ask_for_screen
        self._waiting: deque[tuple[Any, bool]] = deque()
        self._waiting_chars = 0
        # The frame that is on its way, if one is.
        self._sending: asyncio.Task[None] | None = None
        # The one for which a sender waited in vain.
        self._stuck_on: asyncio.Task[None] | None = None
        self._writer: asyncio.Task[None] | None = None
        self._pace = pace
        pace.outboxes.add(self)
        pace.look()

    @property
    def reading(self) -> bool:
        """Whether the browser gets all the output, if late."""
        stuck = self._sending is not None and self._sending is self._stuck_on
        return not (stuck or self._missed or self._ended)

    @property
    def far_behind(self) -> bool:
        """Whether so much waits that no more should be printed if nobody else keeps up."""
        return self._waiting_chars > FAR_BEHIND_CHARS

    async def stop(self) -> None:
        """Send nothing more; the connection has ended."""
        self._pace.outboxes.discard(self)
        self._end()
        # Both: a writer that did not begin has nothing to cancel.
        tasks = [task for task in (self._sending, self._writer) if task is not None]
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    def _end(self) -> None:
        self._ended = True
        self._waiting.clear()
        self._pace.look()

    async def _send(self, message: Any) -> None:
        if message["type"] != "websocket.send":
            if self._writer is not None:
                await asyncio.wait({self._writer}, timeout=_LAST_WORDS_S)
                self._end()
            if self._under.application_state != WebSocketState.DISCONNECTED:
                await self._under.send(message)
            return
        if self._ended:
            raise WebSocketDisconnect(CLOSE_TOO_SLOW, CLOSE_TOO_SLOW_REASON)
        if self._sending is not None:
            self._keep(message)
            self._pace.look()
            await self._hold_up(self._sending)
            return
        # A task of its own: whoever sends may be cancelled, the frame may not.
        self._sending = sending = asyncio.create_task(self._under.send(message))
        try:
            await asyncio.wait({sending}, timeout=_PATIENCE_S)
        finally:
            if sending.done() and not self._waiting:
                self._sending = None
            else:
                self._writer = asyncio.create_task(self._write())
        if sending.cancelled():
            raise WebSocketDisconnect(CLOSE_TOO_SLOW, CLOSE_TOO_SLOW_REASON)
        if sending.done():
            sending.result()

    async def _hold_up(self, sending: asyncio.Task[None]) -> None:
        """Wait while all of the session are well behind; *sending* is on its way."""
        try:
            async with asyncio.timeout(_HOLD_UP_S):
                await self._pace.go_on.wait()
        except TimeoutError:
            self._stuck_on = sending
            self._pace.look()

    def _keep(self, message: Any) -> None:
        output = _is_output(message["text"])
        if output and self._missed:
            return
        self._waiting.append((message, output))
        self._waiting_chars += len(message["text"])
        if self._waiting_chars <= MAX_WAITING_CHARS:
            return
        self._waiting = deque(waiting for waiting in self._waiting if not waiting[1])
        self._waiting_chars = sum(len(message["text"]) for message, _output in self._waiting)
        self._missed = True
        if self._waiting_chars > MAX_WAITING_CHARS:
            self._end()

    async def _write(self) -> None:
        """Send what waits, one after the other, until nothing does."""
        try:
            await self._taken()
            while not self._ended and (self._waiting or self._missed):
                if self._missed:
                    screen = await self._last_screen()
                    # What comes from here on is newer than that screen.
                    self._missed = False
                    if screen is not None:
                        await self._pass_on({"type": "websocket.send", "text": screen})
                    await self._ask_for_screen()
                else:
                    message, _output = self._waiting.popleft()
                    self._waiting_chars -= len(message["text"])
                    await self._pass_on(message)
            if not self._ended:
                self._sending = self._writer = None
                self._pace.look()
                return
        except WebSocketDisconnect:
            self._end()
            return
        except Exception as exc:
            # Too long without a read, or the screen may not be shown.
            logger.warning("browser_outbox_ended error=%s", type(exc).__name__)
            self._end()
        with suppress(Exception):
            await self._under.close(CLOSE_TOO_SLOW, CLOSE_TOO_SLOW_REASON)

    async def _pass_on(self, message: Any) -> None:
        self._sending = asyncio.create_task(self._under.send(message))
        self._pace.look()
        await self._taken()

    async def _taken(self) -> None:
        """Until the browser took the frame that is on its way."""
        assert self._sending is not None
        async with asyncio.timeout(self._idle_limit_s):
            await self._sending
