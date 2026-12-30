#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What somebody sees who came in through an SSH gateway."""

from __future__ import annotations

import asyncio
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING, Any

import pytest
from websockets.exceptions import ConnectionClosedError

from provide.uterm.control_channel import encode_control_frame, encode_terminal_data
from provide.uterm.gateway import ssh_visit
from provide.uterm.gateway.server_client import (
    NoAnswerError,
    NoSshLoginError,
    NotLetInError,
    NotOpenedError,
    Person,
    Session,
    Visitor,
)
from provide.uterm.gateway.ssh_visit import CANNOT_ASK, LOST, NO_SESSIONS, NO_SSH_LOGIN, NOT_LET_IN, NOT_OPENED, visit

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator

VISITOR = Visitor("SHA256:" + "A" * 43, "192.0.2.7")
SESSIONS = (Session("build", "Build machine"), Session("logs", "logs"))
GREETING = "Signed in as alice (operator)\r\n"
LIST = "The sessions you may open:\r\n   1  Build machine  (build)\r\n   2  logs\r\n"
ASKED = "Number, or q to leave: "


class Terminal:
    """Types each of *typed* in turn. A None waits until everything the server said is shown, or for ever."""

    rows = 3

    def __init__(self, *typed: bytes, color_mode: str = "passthrough", stays: bool = False) -> None:
        self.typed, self.color_mode, self.stays = list(typed), color_mode, stays
        self.shown = b""

    async def read(self) -> bytes:
        await asyncio.sleep(0)
        if not self.typed and self.stays:
            await asyncio.Event().wait()
        return self.typed.pop(0) if self.typed else b""

    async def write(self, data: bytes) -> None:
        await asyncio.sleep(0)
        self.shown += data

    @property
    def text(self) -> str:
        return self.shown.decode()


class Socket:
    """Says *messages*, waits until *hears* is typed, and closes."""

    def __init__(self, *messages: str, hears: str = "", code: int | None = 1000, reason: str | None = "") -> None:
        self.messages, self.hears, self.code, self.close_reason = list(messages), hears, code, reason
        self.close_code: int | None = None
        self.heard = ""
        self._news = asyncio.Event()

    async def __aiter__(self) -> AsyncGenerator[str]:
        for message in self.messages:
            yield message
        while self.hears not in self.heard:
            self._news.clear()
            await self._news.wait()
        self.close_code = self.code
        if self.code not in (1000, 1001):
            raise ConnectionClosedError(None, None)

    async def send(self, message: str) -> None:
        self.heard += message
        self._news.set()


class Server:
    """Opens each of *sockets* in turn, or raises it."""

    def __init__(self, *sockets: Socket | Exception, person: Person | Exception | None = None) -> None:
        self.sockets = list(sockets)
        self._person = person or Person("alice", "operator", SESSIONS)
        self.opened: list[str] = []

    async def person(self, visitor: Visitor) -> Person:
        assert visitor is VISITOR
        if isinstance(self._person, Exception):
            raise self._person
        return self._person

    @asynccontextmanager
    async def terminal(self, visitor: Visitor, session_id: str) -> AsyncGenerator[Socket]:
        assert visitor is VISITOR
        self.opened.append(session_id)
        socket = self.sockets.pop(0)
        if isinstance(socket, Exception):
            raise socket
        yield socket


async def _visit(terminal: Terminal, server: Server, wanted: str = "build") -> int:
    async with asyncio.timeout(20):
        return await visit(terminal, server, VISITOR, wanted)  # type: ignore[arg-type]


@pytest.fixture(autouse=True)
def _no_delay(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_visit, "RECONNECT_DELAY_S", 0.01)


# --- who, and what they may open ----------------------------------------------


@pytest.mark.parametrize(
    ("answer", "said"),
    [
        (NoAnswerError(), CANNOT_ASK),
        (NoSshLoginError(), NO_SSH_LOGIN),
        (NotLetInError(), NOT_LET_IN),
        (Person("alice", "operator", ()), f"{GREETING}{NO_SESSIONS}"),
        (Person("al\x1b[31mice\u202e", "op\x07erator", ()), f"Signed in as al[31mice (operator)\r\n{NO_SESSIONS}"),
    ],
)
async def test_who_opens_nothing_is_told_so(answer: Any, said: str) -> None:
    terminal = Terminal()
    assert await _visit(terminal, Server(person=answer)) == 1
    assert terminal.text == f"{said}\r\n"


async def test_the_user_name_opens_its_session_at_once() -> None:
    terminal, server = Terminal(stays=True), Server(Socket())
    assert await _visit(terminal, server, "logs") == 0
    assert (terminal.text, server.opened) == (GREETING, ["logs"])


@pytest.mark.parametrize("wanted", ["alice", "secret", "", "BUILD", "Build machine"])
async def test_any_other_user_name_shows_the_sessions(wanted: str) -> None:
    """The same for a session that is not there and for one they may not open."""
    terminal, server = Terminal(b"2\r", stays=True), Server(Socket())
    assert await _visit(terminal, server, wanted) == 0
    assert terminal.text == f"{GREETING}{LIST}{ASKED}2\r\n"
    assert server.opened == ["logs"]


async def test_a_name_acts_on_no_terminal() -> None:
    sessions = (Session("a", "evil\x1b[2J\r\n9  fake"), Session("\u202eb", "b"))
    terminal = Terminal(b"q\r")
    await _visit(terminal, Server(person=Person("alice", "viewer", sessions)), "")
    assert "\r\n   1  evil[2J9  fake  (a)\r\n   2  b\r\nNumber" in terminal.text


@pytest.mark.parametrize(
    ("typed", "echo", "opened"),
    [
        ([b"1\r"], "1\r\n", ["build"]),
        ([b"1\n"], "1\r\n", ["build"]),
        ([b"1", b"\r\n"], "1\r\n", ["build"]),
        ([b"3\r", b"2\r"], f"3\r\n{ASKED}2\r\n", ["logs"]),
        ([b"0\r2\r"], f"0\r\n{ASKED}2\r\n", ["logs"]),
        ([b"\r2\r"], f"\r\n{ASKED}2\r\n", ["logs"]),
        ([b"x-/:1y\r"], "1\r\n", ["build"]),
        ([b"\x7f12\x7f\x08\x082\r"], "12\b \b\b \b2\r\n", ["logs"]),
        # An arrow or a function key has digits in it.
        ([b"\x1b[3~", b"\x1b[1;5C", b"2\r"], "2\r\n", ["logs"]),
        ([b"12345678\r", b"1\r"], f"123456\r\n{ASKED}1\r\n", ["build"]),
        ([b"q\r"], "q\r\n", []),
        ([b"q1q\r"], "q\r\n", []),
        ([b"q\x7f1q\r"], "q\b \b1\r\n", ["build"]),
        ([b"1\x03"], "1\r\n", []),
        ([b"\x04"], "\r\n", []),
        ([b"1"], "1", []),
        ([], "", []),
    ],
)
async def test_how_a_session_is_chosen(typed: list[bytes], echo: str, opened: list[str]) -> None:
    terminal, server = Terminal(*typed), Server(Socket(hears=""))
    assert await _visit(terminal, server, "") == 0
    assert terminal.text == f"{GREETING}{LIST}{ASKED}{echo}"
    assert server.opened == opened


async def test_who_does_not_choose_is_not_waited_for(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_visit, "CHOICE_TIMEOUT_S", 0.05)
    terminal = Terminal(b"1", stays=True)
    assert await _visit(terminal, Server(), "") == 0
    assert terminal.text.endswith(f"{ASKED}1\r\n")


@pytest.mark.parametrize(("typed", "rest"), [(b"1\rls\r", "ls\r"), (b"1\r\nls\n", "ls\n"), (b"1\nls\n", "ls\n")])
async def test_what_is_typed_after_the_choice_goes_to_the_session(typed: bytes, rest: str) -> None:
    socket = Socket(hears=rest)
    assert await _visit(Terminal(typed, stays=True), Server(socket), "") == 0
    assert socket.heard == rest


# --- the session ----------------------------------------------------------------


async def test_text_goes_both_ways_as_utf_8() -> None:
    typed = "é€😀".encode()
    socket = Socket("grüße ", encode_terminal_data("\x10\x02 😀"), hears="é€😀")
    terminal = Terminal(typed[:1], typed[1:4], typed[4:7], typed[7:], stays=True)
    assert await _visit(terminal, Server(socket)) == 0
    assert terminal.text == f"{GREETING}grüße \x10\x02 😀"
    assert socket.heard == "é€😀"


async def test_a_paste_is_sent_in_pieces_and_a_control_character_is_no_frame() -> None:
    text = "\x10\x02" + "a" * 5000 + "b"
    socket = Socket(hears="a" * 900 + "b")
    sent: list[str] = []
    send = socket.send

    async def note(message: str) -> None:
        sent.append(message)
        await send(message)

    socket.send = note  # type: ignore[method-assign]
    assert await _visit(Terminal(text.encode(), stays=True), Server(socket)) == 0
    assert sent == [encode_terminal_data(text[:4096]), encode_terminal_data(text[4096:])]


@pytest.mark.parametrize(
    ("frame", "shown"),
    [
        ({"type": "term", "data": "x"}, "x"),
        ({"type": "term", "data": 5}, ""),
        ({"type": "term"}, ""),
        ({"type": "hello", "role": "operator"}, ""),
        ({"type": "redirect", "path": "/ws/browser/other/term"}, ""),
        ({"type": "approval_pending", "command": "rm"}, "\r\n[uterm] What you typed waits for an approval.\r\n"),
        ({"type": "worker_disconnected"}, "\r\n[uterm] The session is offline.\r\n"),
        ({"type": "error", "message": "rate_\x1b[2Jlimited"}, "\r\n[uterm] Error: rate_[2Jlimited\r\n"),
        ({"type": "error"}, "\r\n[uterm] Error: \r\n"),
        # What was written before moves up, instead of being erased.
        ({"type": "snapshot", "screen": "a\nb"}, "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[Ha\r\nb"),
        ({"type": "snapshot"}, "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[H"),
        (
            {"type": "snapshot", "screen": "a", "cursor": {"x": 4, "y": 0}},
            "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[Ha\x1b[1;5H",
        ),
        (
            {"type": "snapshot", "screen": "\x1b[1ma", "cursor": {"x": 4, "y": 0}},
            "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[H\x1b[1ma",
        ),
        *(
            (
                {"type": "snapshot", "screen": "a", "cursor": cursor},
                "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[Ha",
            )
            for cursor in (None, [1, 2], {"x": 1}, {"y": 1}, {"x": -1, "y": 0}, {"x": 0, "y": -1}, {"x": True, "y": 1})
        ),
    ],
)
async def test_what_is_shown_of_a_frame(frame: dict[str, Any], shown: str) -> None:
    terminal = Terminal(stays=True)
    assert await _visit(terminal, Server(Socket(encode_control_frame(frame)))) == 0
    assert terminal.text == GREETING + shown


async def test_only_the_first_screen_moves_up_what_was_there() -> None:
    frame = encode_control_frame({"type": "snapshot", "screen": "a"})
    terminal = Terminal(stays=True)
    await _visit(terminal, Server(Socket(frame, frame)))
    assert terminal.text == f"{GREETING}\r\n\r\n\r\n" + "\x1b[!p\x1b[2J\x1b[Ha" * 2


async def test_colours_that_the_terminal_has_not_are_changed() -> None:
    red = "\x1b[38;2;255;0;0mx"
    terminal = Terminal(stays=True, color_mode="256")
    await _visit(terminal, Server(Socket(red)))
    assert terminal.text == f"{GREETING}\x1b[38;5;196mx"


async def test_a_letter_that_has_no_bytes_ends_nothing() -> None:
    terminal, frame = Terminal(stays=True), r'{"type":"term","data":"a\ud800b"}'
    await _visit(terminal, Server(Socket(f"\x10\x02{len(frame):08x}:{frame}")))
    assert terminal.text == f"{GREETING}a?b"


async def test_who_goes_leaves_the_session() -> None:
    assert await _visit(Terminal(b"x"), Server(Socket(hears="more"))) == 0


async def test_what_the_server_says_last_is_still_shown() -> None:
    class Deaf(Socket):
        async def send(self, message: str) -> None:
            raise ConnectionClosedError(None, None)

    terminal = Terminal(b"x", stays=True)
    assert await _visit(terminal, Server(Deaf("one ", "two ", "bye"))) == 0
    assert terminal.text == f"{GREETING}one two bye"


# --- when the connection ends -----------------------------------------------------


async def test_a_removed_key_ends_it_with_the_reason_and_for_good() -> None:
    terminal = Terminal(stays=True)
    assert await _visit(terminal, Server(Socket(code=4403, reason="this SSH key\x1b was removed"))) == 1
    assert terminal.text == f"{GREETING}\r\nThe server has ended this connection: this SSH key was removed\r\n"


@pytest.mark.parametrize("closed", [NotOpenedError(), Socket(code=1008, reason="too many connections")])
async def test_a_session_that_is_closed_to_them_is_not_tried_again(closed: Any) -> None:
    terminal = Terminal(stays=True)
    assert await _visit(terminal, Server(closed)) == 1
    assert terminal.text == f"{GREETING}{NOT_OPENED}\r\n"


@pytest.mark.parametrize("lost", [Socket(code=1012), Socket(code=1001), Socket(code=None), NoAnswerError()])
async def test_a_lost_connection_is_made_again(lost: Any) -> None:
    terminal, server = Terminal(stays=True), Server(lost, Socket("back"))
    assert await _visit(terminal, server) == 0
    assert terminal.text == f"{GREETING}\r\n{LOST}\r\nback"
    assert server.opened == ["build", "build"]


async def test_a_stream_that_cannot_be_read_is_begun_anew() -> None:
    terminal, server = Terminal(stays=True), Server(Socket("\x10\x02zzzzzzzz:{}"), Socket("back"))
    server.sockets[0].hears = "never"  # type: ignore[union-attr]
    assert await _visit(terminal, server) == 0
    assert terminal.text == f"{GREETING}\r\n{LOST}\r\nback"


async def test_what_is_typed_into_nothing_goes_nowhere(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_visit, "RECONNECT_DELAY_S", 0.1)
    socket = Socket(hears="y")
    server = Server(NoAnswerError(), socket)

    class Typist(Terminal):
        async def read(self) -> bytes:
            while self.typed == [b"y"] and len(server.opened) < 2:
                await asyncio.sleep(0.001)
            return await super().read()

    # The rest of the choice, half a character and a command, before there is a session again.
    terminal = Typist(b"1\rls", b"\xc3", b"rm -rf /\r", b"y", stays=True)
    assert await _visit(terminal, server, "") == 0
    assert socket.heard == "y"


@pytest.mark.parametrize("typed", [[b"x\x03"], []])
async def test_who_waits_for_the_server_can_leave(typed: list[bytes], monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_visit, "RECONNECT_DELAY_S", 30)
    assert await _visit(Terminal(*typed), Server(NoAnswerError())) == 0


async def test_a_key_that_is_refused_later_ends_it() -> None:
    terminal = Terminal(stays=True)
    assert await _visit(terminal, Server(Socket(code=1012), NotLetInError())) == 1
    assert terminal.text == f"{GREETING}\r\n{LOST}\r\n{NOT_LET_IN}\r\n"


async def test_it_is_given_up_after_twelve_attempts(monkeypatch: pytest.MonkeyPatch) -> None:
    terminal, server = Terminal(stays=True), Server(*[NoAnswerError()] * 13)
    assert await _visit(terminal, server) == 1
    assert terminal.text == GREETING + f"\r\n{LOST}\r\n" * 12 + f"{CANNOT_ASK}\r\n"
    # A connection that lasted begins the count anew.
    monkeypatch.setattr(ssh_visit, "STEADY_S", 0.0)
    server = Server(*[Socket(code=1012)] * 20, Socket())
    assert await _visit(Terminal(stays=True), server) == 0


async def test_a_fault_here_is_not_hidden() -> None:
    class Broken(Terminal):
        async def write(self, data: bytes) -> None:
            if data == b"boom":
                raise RuntimeError("broken")
            await super().write(data)

    with pytest.raises(RuntimeError, match="broken"):
        await _visit(Broken(stays=True), Server(Socket("boom", hears="never")))


async def test_no_retry_budget_reports_the_first_failure_without_waiting(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_visit, "MAX_RECONNECTS", 0)
    terminal, server = Terminal(stays=True), Server(NoAnswerError())
    assert await _visit(terminal, server) == 1
    assert len(server.opened) == 1
    assert terminal.text == GREETING + f"{CANNOT_ASK}\r\n"
