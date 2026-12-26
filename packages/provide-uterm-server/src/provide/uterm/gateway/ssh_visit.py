#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What somebody sees who came in through an SSH gateway.

Who they are, which sessions they may open, and then the one they chose. This
is written against :class:`Terminal`, which :mod:`provide.uterm.gateway.ssh_server`
makes of an SSH channel.
"""

from __future__ import annotations

import asyncio
import codecs
import time
from contextlib import suppress
from typing import TYPE_CHECKING, Any, Protocol

from websockets.exceptions import ConnectionClosed

from provide.telemetry import get_logger
from provide.uterm.colors import apply_color_mode
from provide.uterm.control_channel import (
    ControlChunk,
    ControlFrameDecoder,
    ControlFrameProtocolError,
    encode_terminal_data,
)
from provide.uterm.gateway.server_client import NoAnswerError, NoSshLoginError, NotLetInError, NotOpenedError
from provide.uterm.server.gateway_login import KEY_ENDED_CLOSE_CODE
from provide.uterm.server.ssh_key_text import without_controls

if TYPE_CHECKING:
    from provide.uterm.colors import ColorMode
    from provide.uterm.gateway.server_client import Person, ServerClient, Visitor

logger = get_logger(__name__)

#: How long somebody may look at the list of sessions.
CHOICE_TIMEOUT_S = 300.0
RECONNECT_DELAY_S = 3.0
MAX_RECONNECTS = 12
#: A connection that lasted this long was one: the attempts are counted anew.
STEADY_S = 60.0
#: How much is typed into a session in one message; the server takes 10,000.
MAX_TYPED_CHARS = 4096

_CTRL_C, _CTRL_D, _ESCAPE = 0x03, 0x04, 0x1B
_ERASE = (0x08, 0x7F)
_ENTER = b"\r\n"
_MAX_DIGITS = 6

CANNOT_ASK = "The server cannot be asked at the moment. Please try again later."
NO_SSH_LOGIN = "This server has no SSH login."
NOT_LET_IN = "The server does not let you in with this key."
NO_SESSIONS = "There is no session that you may open."
LOST = "The connection to the server is lost. Trying again; Ctrl-C leaves."
NOT_OPENED = "The session cannot be opened."


class Terminal(Protocol):
    """The terminal of the visitor."""

    @property
    def rows(self) -> int: ...

    @property
    def color_mode(self) -> ColorMode: ...

    async def read(self) -> bytes:
        """What was typed; nothing at all when they have gone."""

    async def write(self, data: bytes) -> None: ...


class _Left(Exception):  # noqa: N818 — nothing went wrong
    """The visitor has gone."""


async def visit(terminal: Terminal, server: ServerClient, visitor: Visitor, wanted: str) -> int:
    """Take somebody to the session *wanted*, or to one they choose; the exit status."""
    try:
        person = await server.person(visitor)
        await _say(terminal, f"Signed in as {without_controls(person.subject)} ({without_controls(person.role)})")
        session_id, typed = await _choose(terminal, person, wanted)
        if session_id is None:
            await _say(terminal, NO_SESSIONS)
            return 1
        return await _stay(terminal, server, visitor, session_id, typed)
    except NotLetInError:
        await _say(terminal, NOT_LET_IN)
    except NoAnswerError as exc:
        await _say(terminal, why_unanswered(exc))
    except _Left:
        return 0
    return 1


def why_unanswered(error: NoAnswerError) -> str:
    """What a visitor is told whose question the server did not answer."""
    return NO_SSH_LOGIN if isinstance(error, NoSshLoginError) else CANNOT_ASK


async def _say(terminal: Terminal, text: str) -> None:
    await terminal.write(f"{text}\r\n".encode(errors="replace"))


# --- choosing -----------------------------------------------------------------


async def _choose(terminal: Terminal, person: Person, wanted: str) -> tuple[str | None, bytes]:
    """The session to open, and what was typed after the choice."""
    if any(session.session_id == wanted for session in person.sessions):
        return wanted, b""
    if not person.sessions:
        return None, b""
    # The same for a name that is no session and for one they may not open.
    await _say(terminal, "The sessions you may open:")
    for number, session in enumerate(person.sessions, 1):
        name, session_id = without_controls(session.display_name), without_controls(session.session_id)
        await _say(terminal, f"{number:4}  {name}" + (f"  ({session_id})" if session_id != name else ""))
    typed = b""
    try:
        async with asyncio.timeout(CHOICE_TIMEOUT_S):
            while True:
                await terminal.write(b"Number, or q to leave: ")
                answer, typed = await _line(terminal, typed)
                if answer == "q":
                    raise _Left
                if answer and 1 <= int(answer) <= len(person.sessions):
                    return person.sessions[int(answer) - 1].session_id, typed
    except TimeoutError:
        await _say(terminal, "")
        raise _Left from None


async def _line(terminal: Terminal, typed: bytes) -> tuple[str, bytes]:
    """A number or ``q``, as far as Enter, and what was typed after it."""
    line = ""
    while True:
        while not typed:
            typed = await terminal.read()
            if not typed:
                raise _Left
            if _ESCAPE in typed:
                # An arrow or a function key says nothing here, and has digits in it.
                typed = b""
        key, typed = typed[0], typed[1:]
        if key in _ENTER:
            await terminal.write(b"\r\n")
            return line, typed.removeprefix(b"\n") if key == _ENTER[0] else typed
        if key in (_CTRL_C, _CTRL_D):
            await terminal.write(b"\r\n")
            raise _Left
        if key in _ERASE:
            if line:
                line = line[:-1]
                await terminal.write(b"\b \b")
        elif (chr(key) == "q" and not line) or (chr(key) in "0123456789" and line != "q" and len(line) < _MAX_DIGITS):
            line += chr(key)
            await terminal.write(bytes([key]))


# --- the session ----------------------------------------------------------------


async def _stay(terminal: Terminal, server: ServerClient, visitor: Visitor, session_id: str, typed: bytes) -> int:
    """Keep the visitor in the session, across lost connections, until it or they end."""
    screen, keyboard = Screen(terminal), Keyboard(terminal, typed)
    lost = 0
    while True:
        began = time.monotonic()
        try:
            async with server.terminal(visitor, session_id) as socket:
                code, reason = await _relay(terminal, socket, screen, keyboard)
        except NotOpenedError:
            # Said before the upgrade; what a full server says comes after it.
            code, reason = 1008, ""
        except NoAnswerError:
            code, reason = None, ""
        if code == 1000:
            return 0
        if code == KEY_ENDED_CLOSE_CODE:
            await _say(terminal, f"\r\nThe server has ended this connection: {without_controls(reason)}")
            return 1
        if code == 1008:
            await _say(terminal, NOT_OPENED)
            return 1
        lost = 1 if time.monotonic() - began >= STEADY_S else lost + 1
        if lost > MAX_RECONNECTS:
            raise NoAnswerError
        logger.info("gateway_reconnect code=%s attempt=%d", code, lost)
        await _say(terminal, f"\r\n{LOST}")
        await keyboard.idle(RECONNECT_DELAY_S)


async def _relay(terminal: Terminal, socket: Any, screen: Screen, keyboard: Keyboard) -> tuple[int | None, str]:
    """Pass everything both ways; the code and the reason with which the server closed."""

    async def show() -> None:
        decoder = ControlFrameDecoder()
        with suppress(ConnectionClosed, ControlFrameProtocolError):
            async for message in socket:
                for event in decoder.feed(message):
                    await terminal.write(screen.paint(event))

    async def send() -> None:
        with suppress(ConnectionClosed):
            while True:
                text = await keyboard.read()
                for start in range(0, len(text), MAX_TYPED_CHARS):
                    await socket.send(encode_terminal_data(text[start : start + MAX_TYPED_CHARS]))
        # What the server said before it closed is still to be shown.
        await shown

    shown = asyncio.create_task(show())
    sent = asyncio.create_task(send())
    try:
        done, _ = await asyncio.wait((shown, sent), return_when=asyncio.FIRST_COMPLETED)
        for task in done:
            task.result()
    finally:
        shown.cancel()
        sent.cancel()
        await asyncio.gather(shown, sent, return_exceptions=True)
    return socket.close_code, socket.close_reason or ""


class Keyboard:
    """What the visitor types, as text."""

    def __init__(self, terminal: Terminal, typed: bytes) -> None:
        self._terminal, self._typed = terminal, typed
        self._decoder = codecs.getincrementaldecoder("utf-8")("replace")

    async def read(self) -> str:
        """The next of it; a character that arrives in pieces is waited for."""
        text = ""
        while not text:
            typed, self._typed = self._typed or await self._terminal.read(), b""
            if not typed:
                raise _Left
            text = self._decoder.decode(typed)
        return text

    async def idle(self, seconds: float) -> None:
        """Wait, with no session to type into: what is typed goes nowhere, but Ctrl-C leaves."""
        self._typed = b""
        self._decoder.reset()
        with suppress(TimeoutError):
            async with asyncio.timeout(seconds):
                while True:
                    typed = await self._terminal.read()
                    if not typed or _CTRL_C in typed:
                        raise _Left


class Screen:
    """Makes terminal output of what the server sends, as the web page does."""

    def __init__(self, terminal: Terminal) -> None:
        self._terminal = terminal
        self._painted = False

    def paint(self, event: Any) -> bytes:
        text: str
        if not isinstance(event, ControlChunk):
            text = event.data
        elif event.control.get("type") == "term":
            text = _text(event.control.get("data"))
        elif event.control.get("type") == "snapshot":
            text = self._snapshot(event.control)
        else:
            text = _notice(event.control)
        shown: str = apply_color_mode(text, self._terminal.color_mode)
        return shown.encode(errors="replace")

    def _snapshot(self, frame: dict[str, Any]) -> str:
        screen = _text(frame.get("screen"))
        text = _PREAMBLE + screen.replace("\n", "\r\n") + _cursor(screen, frame.get("cursor"))
        if not self._painted:
            # What was written so far moves up out of sight instead of being erased.
            self._painted = True
            text = "\r\n" * self._terminal.rows + text
        return text


#: Reset, clear and home: the state a snapshot is painted from.
_PREAMBLE = "\x1b[!p\x1b[2J\x1b[H"


def _text(value: Any) -> str:
    return value if isinstance(value, str) else ""


def _cursor(screen: str, cursor: Any) -> str:
    """Puts the cursor where a snapshot of plain text says it is.

    A screen with escape sequences does that itself.
    """
    if "\x1b" in screen or not isinstance(cursor, dict):
        return ""
    x, y = cursor.get("x"), cursor.get("y")
    if type(x) is not int or type(y) is not int or x < 0 or y < 0:
        return ""
    return f"\x1b[{y + 1};{x + 1}H"


def _notice(frame: dict[str, Any]) -> str:
    """What somebody has to know although it is no terminal output."""
    match frame.get("type"):
        case "approval_pending":
            text = "What you typed waits for an approval."
        case "worker_disconnected":
            text = "The session is offline."
        case "error":
            text = f"Error: {without_controls(_text(frame.get('message')))}"
        case _:
            return ""
    return f"\r\n[uterm] {text}\r\n"
