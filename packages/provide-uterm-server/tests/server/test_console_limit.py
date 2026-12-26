#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Attaching to a console takes so long and no longer, whichever part of it does not go on."""

from __future__ import annotations

import socket
import ssl
import struct
import threading
import time
from io import BytesIO
from typing import TYPE_CHECKING, Any
from unittest.mock import MagicMock, call

import pytest

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server import vnc_upstream
from provide.uterm.server.graphical_targets import GraphicalTargetDefinition
from provide.uterm.server.rfb_session import RfbGraphicalSession
from provide.uterm.server.vnc_upstream import RfbDialConfig, dial_checked, hung_up_at

if TYPE_CHECKING:
    from collections.abc import Iterator

SOON_S = 0.2
LONG_S = 10.0
READY = b"RFB 003.008\n" + bytes([1, 1]) + struct.pack(">I", 0) + struct.pack(">HH", 8, 4) + bytes(20)
DIAL = RfbDialConfig(host="console", port=5900, connect_timeout_s=LONG_S)


@pytest.fixture
def console(monkeypatch: pytest.MonkeyPatch) -> Iterator[socket.socket]:
    """The console's end of the connection that the next dial gets."""
    ours, theirs = socket.socketpair()
    monkeypatch.setattr(vnc_upstream.socket, "create_connection", lambda _address, _timeout: ours)
    with ours, theirs:
        yield theirs


def _target(**config: Any) -> GraphicalTargetDefinition:
    return GraphicalTargetDefinition(
        target_id="t", protocol="rfb", endpoint="console:5900", config={"connect_timeout_s": LONG_S, **config}
    )


def _connect(limit: float, **config: Any) -> RfbGraphicalSession:
    return RfbGraphicalSession.connect(_target(**config), ("192.0.2.1",), time.monotonic() + limit)


def test_the_limit_is_that_of_every_port() -> None:
    assert TerminalDefaults.CONSOLE_HANDSHAKE_S == 15.0


@pytest.mark.parametrize("greeting", [b"", b"RFB 003.008\n", READY[:-1]])
@pytest.mark.parametrize("tls", [False, True])
def test_a_console_that_stops_answering_is_let_go(console: socket.socket, greeting: bytes, tls: bool) -> None:
    console.sendall(b"" if tls else greeting)
    began = time.monotonic()
    with pytest.raises(OSError, match=r"."):
        _connect(SOON_S, tls=tls, tls_insecure=tls)
    assert SOON_S <= time.monotonic() - began < LONG_S / 2
    console.settimeout(LONG_S)
    while console.recv(4096):
        pass  # what it was sent before; then the end, as nothing stays connected


def test_a_console_that_answers_too_slowly_is_let_go(console: socket.socket) -> None:
    done = threading.Event()

    def dribble() -> None:
        for byte in READY:
            if done.wait(SOON_S / 5):
                return
            try:
                console.sendall(bytes([byte]))
            except OSError:
                return

    slow = threading.Thread(target=dribble, daemon=True)
    slow.start()
    began = time.monotonic()
    try:
        with pytest.raises(ConnectionError):
            _connect(SOON_S)
        assert time.monotonic() - began < len(READY) * SOON_S / 10
    finally:
        done.set()
        slow.join(LONG_S)


def test_a_console_that_is_ready_in_time_stays(console: socket.socket) -> None:
    console.sendall(READY)
    session = _connect(SOON_S)
    time.sleep(SOON_S * 1.5)
    assert not session._closed.is_set()
    session.close()


def test_an_address_has_what_is_left_of_the_time_and_no_more(monkeypatch: pytest.MonkeyPatch) -> None:
    clock = MagicMock(side_effect=[100.0, 112.0, 115.0])
    monkeypatch.setattr(vnc_upstream.time, "monotonic", clock)
    connect = MagicMock(side_effect=OSError("refused"))
    with pytest.raises(TimeoutError, match=r"^the console was not ready in time$"):
        dial_checked(DIAL, ("192.0.2.1", "192.0.2.2", "192.0.2.3"), 115.0, connect)
    assert connect.call_args_list == [call(("192.0.2.1", 5900), LONG_S), call(("192.0.2.2", 5900), 3.0)]


def test_a_tls_handshake_is_begun_with_the_name_and_watched(monkeypatch: pytest.MonkeyPatch) -> None:
    raw, wrapped, context = MagicMock(), MagicMock(), MagicMock()
    wrapped.makefile.side_effect = [BytesIO(), BytesIO()]
    context.wrap_socket.return_value = wrapped
    monkeypatch.setattr(vnc_upstream, "_ssl_context", lambda *, tls_insecure: context)
    dial = RfbDialConfig(host="console", port=5900, tls=True)
    dial_checked(dial, ("192.0.2.1",), time.monotonic() + LONG_S, lambda *_: raw)
    context.wrap_socket.assert_called_once_with(raw, server_hostname="console", do_handshake_on_connect=False)
    assert [name for name, _, _ in wrapped.mock_calls][:2] == ["do_handshake", "settimeout"]


def test_a_tls_handshake_that_fails_leaves_nothing_open(monkeypatch: pytest.MonkeyPatch) -> None:
    raw, wrapped, context = MagicMock(), MagicMock(), MagicMock()
    wrapped.do_handshake.side_effect = ssl.SSLError("bad certificate")
    context.wrap_socket.return_value = wrapped
    monkeypatch.setattr(vnc_upstream, "_ssl_context", lambda *, tls_insecure: context)
    dial = RfbDialConfig(host="console", port=5900, tls=True)
    with pytest.raises(ssl.SSLError, match="bad certificate"):
        dial_checked(dial, ("192.0.2.1",), time.monotonic() + LONG_S, lambda *_: raw)
    wrapped.close.assert_called_once_with()


def test_what_is_done_too_late_is_not_done(monkeypatch: pytest.MonkeyPatch) -> None:
    """The connection may be shut down already when its last answer has just been read."""
    monkeypatch.setattr(vnc_upstream.time, "monotonic", MagicMock(side_effect=[1.0, 31.0]))
    with pytest.raises(TimeoutError, match=r"^the console was not ready in time$"), hung_up_at(BytesIO(), 31.0):
        pass


def test_nothing_waits_once_a_console_is_ready() -> None:
    before = set(threading.enumerate())
    with hung_up_at(BytesIO(), time.monotonic() + LONG_S):
        (timer,) = set(threading.enumerate()) - before
        assert timer.daemon
    timer.join(LONG_S / 2)
    assert not timer.is_alive()
