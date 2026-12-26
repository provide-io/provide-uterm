#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm share`` ends with its program, with its tunnel, and when it is told to: real programs and sockets."""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import os
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from unittest.mock import patch

import pytest
from websockets.asyncio.client import ClientConnection
from websockets.datastructures import Headers
from websockets.exceptions import ConnectionClosed
from websockets.sync.server import Request, Response, ServerConnection, serve

from provide.uterm.cli._tunnel_socket import say_how_long
from provide.uterm.cli.inspect import _cmd_inspect
from provide.uterm.cli.share import _cmd_share, _run_share
from provide.uterm.cli.tunnel import _cmd_tunnel
from provide.uterm.tunnel.protocol import CHANNEL_DATA, FLAG_EOF, encode_frame

if sys.platform == "win32":
    pytest.skip("uterm share needs a POSIX terminal", allow_module_level=True)

import pty
import termios

from provide.uterm.tunnel.pty_capture import SpawnedPty, spawn_pty

EOF_FRAME = encode_frame(CHANNEL_DATA, b"", flags=FLAG_EOF)
#: Longer than anything here takes, and far shorter than what would hold it up.
LIMIT_S = 20


class _Server:
    """The far end of a tunnel. It keeps what comes, and does *on_open* with each connection."""

    def __init__(self, on_open: Callable[[ServerConnection], object]) -> None:
        self.frames: list[bytes] = []
        self.opened = threading.Event()
        self.over = threading.Event()
        self._on_open = on_open
        self._server = serve(self._serve, "127.0.0.1", 0)
        self.url = f"ws://127.0.0.1:{self._server.socket.getsockname()[1]}/tunnel/t"
        threading.Thread(target=self._server.serve_forever, daemon=True).start()

    def _serve(self, connection: ServerConnection) -> None:
        self.opened.set()
        self._on_open(connection)
        with contextlib.suppress(ConnectionClosed):
            for message in connection:
                assert isinstance(message, bytes)
                self.frames.append(message)
        self.over.set()

    def output(self) -> bytes:
        return b"".join(frame[2:] for frame in self.frames if frame != EOF_FRAME)

    def stop(self) -> None:
        self._server.shutdown()


@contextlib.contextmanager
def _server(on_open: Callable[[ServerConnection], object] = lambda _connection: None) -> Iterator[_Server]:
    server = _Server(on_open)
    try:
        yield server
    finally:
        server.stop()


def _outcome_of(call: Callable[[], object]) -> object:
    """What *call* comes to, which it has to within the limit."""
    outcome: list[object] = []

    def run() -> None:
        try:
            outcome.append(call())
        except BaseException as exc:
            outcome.append(exc)

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    thread.join(LIMIT_S)
    assert not thread.is_alive(), "it goes on"
    return outcome[0]


def _share(server: _Server, *cmd: str) -> object:
    args = argparse.Namespace(
        server="http://127.0.0.1", cmd=list(cmd), token="t", token_file=None, attach=False, display_name="d"
    )
    with patch("provide.uterm.cli.share._create_tunnel", return_value={"ws_endpoint": server.url}):
        return _outcome_of(lambda: _cmd_share(args))


def test_it_ends_with_its_program() -> None:
    with _server() as server:
        assert _share(server, "sh", "-c", "echo the last words") is None
        assert server.over.wait(LIMIT_S)
    assert server.output() == b"the last words\r\n"
    assert server.frames[-1] == EOF_FRAME


def test_it_ends_with_its_tunnel_and_says_so(capsys: pytest.CaptureFixture[str]) -> None:
    with _server(lambda connection: connection.close()) as server:
        outcome = _share(server, "sleep", "60")
    assert isinstance(outcome, SystemExit)
    assert outcome.code == 1
    assert capsys.readouterr().err == "error: the server has ended the tunnel\n"


def test_it_says_why_its_tunnel_was_ended(capsys: pytest.CaptureFixture[str]) -> None:
    with _server(lambda connection: connection.close(4410, "no longer\x1b[2J valid")) as server:
        outcome = _share(server, "sleep", "60")
    assert isinstance(outcome, SystemExit)
    assert outcome.code == 1
    assert capsys.readouterr().err == "error: the server has ended the tunnel: no longer[2J valid\n"


@pytest.mark.parametrize("command", ["share", "tunnel", "inspect"])
def test_a_tunnel_that_ends_before_the_first_word_is_told_like_any_other(
    command: str, free_port: int, capsys: pytest.CaptureFixture[str]
) -> None:
    send = ClientConnection.send

    async def too_late(connection: ClientConnection, message: bytes) -> None:
        await connection.wait_closed()
        await send(connection, message)

    run = {"share": _cmd_share, "tunnel": _cmd_tunnel, "inspect": _cmd_inspect}[command]
    args = argparse.Namespace(
        server="http://127.0.0.1",
        port=free_port,
        cmd=["sleep", "60"],
        token="t",
        token_file=None,
        attach=False,
        display_name="d",
    )
    with (
        _server(lambda connection: connection.close(4410, "no longer valid")) as server,
        patch(f"provide.uterm.cli.{command}._create_tunnel", return_value={"ws_endpoint": server.url}),
        patch.object(ClientConnection, "send", too_late),
    ):
        outcome = _outcome_of(lambda: run(args))
    assert isinstance(outcome, SystemExit), outcome
    assert outcome.code == 1
    assert capsys.readouterr().err == "error: the server has ended the tunnel: no longer valid\n"


@pytest.mark.parametrize("command", ["share", "tunnel", "inspect"])
@pytest.mark.parametrize(
    ("body", "why"),
    [
        (b'{"detail": "authentication\\u001b[2J required"}', "authentication[2J required"),
        (b'{"detail": 5}', "HTTP 401"),
        (b'{"detail": ""}', "HTTP 401"),
        (b"[]", "HTTP 401"),
        (b"\xff not for us", "HTTP 401"),
        (b"", "HTTP 401"),
    ],
)
def test_a_tunnel_that_is_never_opened_says_why(
    command: str, body: bytes, why: str, free_port: int, capsys: pytest.CaptureFixture[str]
) -> None:
    """The server says it in the answer to the handshake; there is no connection that it could close."""

    def refuse(_connection: ServerConnection, _request: Request) -> Response:
        return Response(401, "Unauthorized", Headers({"Content-Length": str(len(body))}), body)

    run = {"share": _cmd_share, "tunnel": _cmd_tunnel, "inspect": _cmd_inspect}[command]
    args = argparse.Namespace(
        server="http://127.0.0.1", port=free_port, cmd=["sleep", "60"], token="t", token_file=None, display_name="d"
    )
    with serve(lambda _connection: None, "127.0.0.1", 0, process_request=refuse) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"ws://127.0.0.1:{server.socket.getsockname()[1]}/tunnel/t"
        with patch(f"provide.uterm.cli.{command}._create_tunnel", return_value={"ws_endpoint": url}):
            outcome = _outcome_of(lambda: run(args))
        server.shutdown()
    assert isinstance(outcome, SystemExit), outcome
    assert outcome.code == 1
    assert capsys.readouterr().err == f"error: the server does not open the tunnel: {why}\n"


@pytest.fixture
def in_new_york(monkeypatch: pytest.MonkeyPatch) -> Iterator[None]:
    monkeypatch.setenv("TZ", "America/New_York")
    time.tzset()
    yield
    monkeypatch.undo()
    time.tzset()


@pytest.mark.usefixtures("in_new_york")
@pytest.mark.parametrize("command", ["share", "tunnel", "inspect"])
def test_it_says_at_the_start_until_when_the_links_are_good(
    command: str, free_port: int, capsys: pytest.CaptureFixture[str]
) -> None:
    run = {"share": _cmd_share, "tunnel": _cmd_tunnel, "inspect": _cmd_inspect}[command]
    args = argparse.Namespace(
        server="http://127.0.0.1", port=free_port, cmd=["true"], token="t", token_file=None, display_name="d"
    )
    with _server(lambda connection: connection.close()) as server:
        made = {"ws_endpoint": server.url, "share_url": "http://there/s/t", "expires_at": 1_800_000_000.5}
        with patch(f"provide.uterm.cli.{command}._create_tunnel", return_value=made):
            _outcome_of(lambda: run(args))
    lines = capsys.readouterr().out.splitlines()
    said = lines.index("  Whoever opens a link may stay until 2027-01-15 03:00 EST.")
    assert any("http://there/s/t" in line for line in lines[:said])


@pytest.mark.parametrize("ends", [None, "soon", True, float("nan"), float("inf"), 1e300, -1e300])
def test_a_time_that_is_none_is_not_told(ends: object, capsys: pytest.CaptureFixture[str]) -> None:
    say_how_long({"expires_at": ends})
    say_how_long({})
    assert capsys.readouterr().out == ""


def test_the_inspector_ends_with_its_tunnel_as_well(capsys: pytest.CaptureFixture[str]) -> None:
    """Nobody is there any more who looks at the traffic."""
    args = argparse.Namespace(server="http://127.0.0.1", port=9, token="t", token_file=None)
    with (
        _server(lambda connection: connection.close(4410, "no longer valid")) as server,
        patch("provide.uterm.cli.inspect._create_tunnel", return_value={"ws_endpoint": server.url}),
    ):
        outcome = _outcome_of(lambda: _cmd_inspect(args))
    assert isinstance(outcome, SystemExit)
    assert outcome.code == 1
    assert capsys.readouterr().err == "error: the server has ended the tunnel: no longer valid\n"


def test_it_ends_with_its_tunnel_while_its_program_talks() -> None:
    with _server(lambda connection: connection.close()) as server:
        outcome = _share(server, "yes")
    assert isinstance(outcome, SystemExit)


def test_it_is_stopped_while_its_program_is_quiet() -> None:
    async def stopped(program: SpawnedPty, server: _Server) -> None:
        # What asyncio.run does for Ctrl+C.
        sharing = asyncio.create_task(_run_share(program, server.url, ""))
        while not server.frames:
            await asyncio.sleep(0.01)
        sharing.cancel()
        await sharing

    with _server() as server:
        program = spawn_pty(["sh", "-c", "echo here; sleep 60"])
        try:
            outcome = _outcome_of(lambda: asyncio.run(stopped(program, server)))
        finally:
            program.close()
        assert isinstance(outcome, asyncio.CancelledError)
        assert server.over.wait(LIMIT_S)
    assert server.output() == b"here\r\n"
    assert server.frames[-1] == EOF_FRAME


def _typed_at_an_attached_terminal(server: _Server, *typed: bytes) -> object:
    """What sharing one's own terminal comes to when *typed* is typed there, one after the other."""
    near, far = pty.openpty()
    args = argparse.Namespace(
        server="http://127.0.0.1", cmd=[], token="t", token_file=None, attach=True, display_name="d"
    )

    def person() -> None:
        for number, keys in enumerate(typed):
            while len(server.frames) < number or not server.opened.is_set():
                time.sleep(0.01)
            os.write(near, keys)

    try:
        with (
            patch("provide.uterm.cli.share._create_tunnel", return_value={"ws_endpoint": server.url}),
            patch("sys.stdin") as stdin,
        ):
            stdin.fileno.return_value = far
            before = termios.tcgetattr(far)
            threading.Thread(target=person, daemon=True).start()
            outcome = _outcome_of(lambda: _cmd_share(args))
            assert termios.tcgetattr(far) == before
        return outcome
    finally:
        os.close(near)
        os.close(far)


def test_ctrl_c_ends_the_sharing_of_ones_own_terminal() -> None:
    with _server() as server:
        assert _typed_at_an_attached_terminal(server, b"\x03") is None
        assert server.over.wait(LIMIT_S)
    assert server.frames == [EOF_FRAME]


def test_what_was_typed_before_ctrl_c_is_shared_and_nothing_after_it() -> None:
    with _server() as server:
        assert _typed_at_an_attached_terminal(server, b"one", b"two\x03three") is None
        assert server.over.wait(LIMIT_S)
    assert server.output() == b"onetwo"
    assert server.frames[-1] == EOF_FRAME


async def test_a_program_gets_all_that_is_typed_however_slowly_it_reads() -> None:
    typed = b"0123456789abcdef" * 4096
    program = spawn_pty(["sh", "-c", f"stty raw -echo; echo ready; sleep 1; head -c {len(typed)} | cksum; sleep 60"])
    try:
        async with asyncio.timeout(LIMIT_S):
            shown = b""
            while b"ready" not in shown:
                shown += await program.read()
            writing = asyncio.create_task(program.write(typed))
            await asyncio.sleep(0)
            assert not writing.done()
            while not shown.split(b"ready")[1].strip():
                shown += await program.read()
            await writing
    finally:
        program.close()
    summed = subprocess.run(["cksum"], input=typed, capture_output=True, check=True)
    assert shown.split(b"ready")[1].split() == summed.stdout.split()
