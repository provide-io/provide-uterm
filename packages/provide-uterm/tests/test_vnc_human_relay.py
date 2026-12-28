#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Human VNC stream relay — upstream pump + RFB client input filter."""

from __future__ import annotations

import io
import os
import socket
import threading
import time
from contextlib import suppress
from pathlib import Path

import pytest
from provide.uterm.vnc import hang_up, run_human_relay_streams

from provide.uterm.bridge.policy import can_inject


def _handshake() -> bytes:
    return b"RFB 003.008\n" + bytes([1]) + bytes([1])


def _key_event() -> bytes:
    return bytes([4]) + bytes(7)


def _policy_allow(sid: str, lid: str, _pid: str, role: str) -> bool:
    return can_inject(sid, lid, role) is None


def test_bytesio_relay_forwards_upstream_and_filters_key() -> None:
    """Pre-buffered BytesIO: upstream video passes; key inject needs lease+role."""
    browser_r = io.BytesIO(_handshake() + _key_event())
    browser_w = io.BytesIO()
    upstream_r = io.BytesIO(b"SERVER-FRAME-DATA")
    upstream_w = io.BytesIO()

    run_human_relay_streams(
        browser_r,
        browser_w,
        upstream_r,
        upstream_w,
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="lease-1",
        principal_id="alice",
        principal_role="operator",
    )

    assert browser_w.getvalue() == b"SERVER-FRAME-DATA"
    # handshake (14) + key (8)
    assert len(upstream_w.getvalue()) == 14 + 8


def test_on_upstream_eof_callback_fires_once_drained() -> None:
    """The upstream-EOF hook fires after the pump drains all upstream bytes."""
    browser_r = io.BytesIO(_handshake())
    browser_w = io.BytesIO()
    upstream_r = io.BytesIO(b"SERVER-FRAME-DATA")
    upstream_w = io.BytesIO()
    calls: list[int] = []

    run_human_relay_streams(
        browser_r,
        browser_w,
        upstream_r,
        upstream_w,
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="lease-1",
        principal_id="alice",
        principal_role="operator",
        on_upstream_eof=lambda: calls.append(1),
    )

    assert browser_w.getvalue() == b"SERVER-FRAME-DATA"  # fully drained before the hook
    assert calls == [1]


def test_on_upstream_eof_callback_error_is_swallowed() -> None:
    """A raising upstream-EOF hook is logged, never kills the pump/relay."""
    browser_r = io.BytesIO(_handshake())
    browser_w = io.BytesIO()
    upstream_r = io.BytesIO(b"vid")
    upstream_w = io.BytesIO()

    def _boom() -> None:
        raise RuntimeError("teardown hook blew up")

    # Must not raise: the callback error is caught and logged.
    run_human_relay_streams(
        browser_r,
        browser_w,
        upstream_r,
        upstream_w,
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="lease-1",
        principal_id="alice",
        principal_role="operator",
        on_upstream_eof=_boom,
    )

    assert browser_w.getvalue() == b"vid"


def test_bytesio_nil_can_inject_fails_closed() -> None:
    browser_r = io.BytesIO(_handshake() + _key_event())
    browser_w = io.BytesIO()
    upstream_r = io.BytesIO(b"vid")
    upstream_w = io.BytesIO()

    run_human_relay_streams(
        browser_r,
        browser_w,
        upstream_r,
        upstream_w,
        can_inject=None,
        session_id="s1",
        lease_id="lease-1",
        principal_id="alice",
        principal_role="operator",
    )

    assert browser_w.getvalue() == b"vid"
    assert len(upstream_w.getvalue()) == 14  # handshake only


def test_bytesio_viewer_drops_key() -> None:
    browser_r = io.BytesIO(_handshake() + _key_event())
    browser_w = io.BytesIO()
    upstream_r = io.BytesIO(b"")
    upstream_w = io.BytesIO()

    run_human_relay_streams(
        browser_r,
        browser_w,
        upstream_r,
        upstream_w,
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="lease-1",
        principal_id="v",
        principal_role="viewer",
    )

    assert len(upstream_w.getvalue()) == 14


def test_bytesio_no_lease_drops_key() -> None:
    browser_r = io.BytesIO(_handshake() + _key_event())
    browser_w = io.BytesIO()
    upstream_r = io.BytesIO(b"")
    upstream_w = io.BytesIO()

    run_human_relay_streams(
        browser_r,
        browser_w,
        upstream_r,
        upstream_w,
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="",
        principal_id="op",
        principal_role="operator",
    )

    assert len(upstream_w.getvalue()) == 14


def test_upstream_partial_flush_before_eof() -> None:
    """RFB banner must reach browser before upstream EOF (live VNC shape).

    x11vnc sends ProtocolVersion then waits; a pump that only flushes on EOF
    would deadlock the browser handshake.
    """
    browser_c, browser_s = socket.socketpair()
    upstream_c, upstream_s = socket.socketpair()
    try:
        banner = b"RFB 003.008\n"
        hold = threading.Event()

        def _server_peer() -> None:
            upstream_s.sendall(banner)
            # Hold the upstream open (no EOF) until the browser saw the banner.
            hold.wait(timeout=5.0)
            with suppress(OSError):
                upstream_s.shutdown(socket.SHUT_WR)

        t_server = threading.Thread(target=_server_peer, daemon=True)
        t_server.start()

        # buffering=0 matches production dial + ws_gui_vnc socketpair streams.
        browser_r = browser_s.makefile("rb", buffering=0)
        browser_w = browser_s.makefile("wb", buffering=0)
        upstream_r = upstream_c.makefile("rb", buffering=0)
        upstream_w = upstream_c.makefile("wb", buffering=0)

        def _run() -> None:
            try:
                run_human_relay_streams(
                    browser_r,
                    browser_w,
                    upstream_r,
                    upstream_w,
                    can_inject=_policy_allow,
                    session_id="sess",
                    lease_id="L1",
                    principal_id="bob",
                    principal_role="admin",
                )
            except Exception:
                # Browser SHUT_WR ends the filter read; treat as normal teardown.
                pass
            finally:
                for f in (browser_r, browser_w, upstream_r, upstream_w):
                    with suppress(OSError):
                        f.close()

        t_relay = threading.Thread(target=_run, daemon=True)
        t_relay.start()

        browser_c.settimeout(2.0)
        got = browser_c.recv(64)
        assert got == banner, f"expected RFB banner before upstream EOF, got {got!r}"
        # Unblock server peer + relay (browser closes read side).
        hold.set()
        with suppress(OSError):
            browser_c.shutdown(socket.SHUT_WR)
        t_server.join(timeout=2.0)
        t_relay.join(timeout=2.0)
    finally:
        for s in (browser_c, browser_s, upstream_c, upstream_s):
            with suppress(OSError):
                s.close()


def test_socketpair_bidirectional_relay() -> None:
    """Concurrent duplex via socketpair (mirrors live WS↔TCP shape)."""
    browser_c, browser_s = socket.socketpair()
    upstream_c, upstream_s = socket.socketpair()
    try:
        # Client (browser) side writes handshake+key into browser_c.
        # Server (upstream) side writes video into upstream_s.
        client_payload = _handshake() + _key_event()
        server_payload = b"RFB-SERVER-BYTES-xyz"

        got_video = b""

        def _client_peer() -> None:
            nonlocal got_video
            browser_c.sendall(client_payload)
            # It sees the video before it goes: what comes later is for nobody.
            browser_c.settimeout(5.0)
            with suppress(OSError):
                while len(got_video) < len(server_payload) and (chunk := browser_c.recv(4096)):
                    got_video += chunk
            browser_c.shutdown(socket.SHUT_WR)

        def _server_peer() -> None:
            upstream_s.sendall(server_payload)
            upstream_s.shutdown(socket.SHUT_WR)

        t_client = threading.Thread(target=_client_peer, daemon=True)
        t_server = threading.Thread(target=_server_peer, daemon=True)
        t_client.start()
        t_server.start()

        # socket.makefile has no closefd kw; use separate r/w views then close sockets only.
        browser_r = browser_s.makefile("rb")
        browser_w = browser_s.makefile("wb")
        upstream_r = upstream_c.makefile("rb")
        upstream_w = upstream_c.makefile("wb")
        try:
            run_human_relay_streams(
                browser_r,
                browser_w,
                upstream_r,
                upstream_w,
                can_inject=_policy_allow,
                session_id="sess",
                lease_id="L1",
                principal_id="bob",
                principal_role="admin",
            )
        finally:
            for f in (browser_r, browser_w, upstream_r, upstream_w):
                with suppress(OSError):
                    f.close()

        t_client.join(timeout=2.0)
        t_server.join(timeout=2.0)

        assert got_video == server_payload

        # What the "upstream" peer received (handshake + key, inject allowed).
        got_input = b""
        upstream_s.settimeout(1.0)
        try:
            while True:
                chunk = upstream_s.recv(4096)
                if not chunk:
                    break
                got_input += chunk
        except (TimeoutError, OSError):
            # Timeout or socket close ends the read; the assert below checks what arrived.
            pass
        assert got_input == client_payload
    finally:
        for s in (browser_c, browser_s, upstream_c, upstream_s):
            with suppress(OSError):
                s.close()


class _NoFlushWriter:
    """Write-only stream with no flush() and no fileno() (BytesIO has both)."""

    def __init__(self) -> None:
        self.buf = bytearray()

    def write(self, data: bytes) -> int:
        self.buf.extend(data)
        return len(data)


class _FakeFdStream:
    """Stream with a descriptor, so that hang_up closes it. It is one of its own, and no socket."""

    def __init__(self, data: bytes = b"", *, close: object = "default") -> None:
        self._buf = io.BytesIO(data)
        self._null = Path(os.devnull).open("rb")  # noqa: SIM115
        if close != "default":
            self.close = close  # type: ignore[assignment]

    def fileno(self) -> int:
        return self._null.fileno()

    def read(self, n: int) -> bytes:
        return self._buf.read(n)

    def write(self, data: bytes) -> int:
        return len(data)


class _RaisingReader:
    def __init__(self, exc: BaseException) -> None:
        self._exc = exc

    def read(self, _n: int) -> bytes:
        raise self._exc


def test_streams_without_flush_are_relayed() -> None:
    # Neither write side exposes flush(): exercises the "flush not callable" paths.
    browser_w = _NoFlushWriter()
    upstream_w = _NoFlushWriter()
    run_human_relay_streams(
        io.BytesIO(_handshake()),
        browser_w,  # type: ignore[arg-type]
        io.BytesIO(b"FRAME"),
        upstream_w,  # type: ignore[arg-type]
        can_inject=None,
        session_id="s",
        lease_id="l",
        principal_id="p",
        principal_role="operator",
    )
    assert bytes(browser_w.buf) == b"FRAME"
    assert bytes(upstream_w.buf) == _handshake()


def test_pump_read_oserror_is_logged_not_fatal() -> None:
    # A shutdown-race read error (OSError) is logged and swallowed.
    run_human_relay_streams(
        io.BytesIO(_handshake()),
        io.BytesIO(),
        _RaisingReader(OSError("pipe closed")),  # type: ignore[arg-type]
        io.BytesIO(),
        can_inject=None,
        session_id="s",
        lease_id="l",
        principal_id="p",
        principal_role="operator",
    )


def test_pump_read_fatal_error_is_reraised() -> None:
    # A non-OSError pump failure propagates after the relay unwinds.
    with pytest.raises(RuntimeError, match="boom"):
        run_human_relay_streams(
            io.BytesIO(_handshake()),
            io.BytesIO(),
            _RaisingReader(RuntimeError("boom")),  # type: ignore[arg-type]
            io.BytesIO(),
            can_inject=None,
            session_id="s",
            lease_id="l",
            principal_id="p",
            principal_role="operator",
        )


def test_unblock_fd_close_oserror_swallowed() -> None:
    def _raise() -> None:
        raise OSError("already closed")

    browser_w = _FakeFdStream(close=_raise)
    run_human_relay_streams(
        io.BytesIO(_handshake()),
        browser_w,  # type: ignore[arg-type]
        io.BytesIO(),
        io.BytesIO(),
        can_inject=None,
        session_id="s",
        lease_id="l",
        principal_id="p",
        principal_role="operator",
    )


def test_a_console_with_a_picture_that_stands_still_ends_with_its_client() -> None:
    """Nothing comes from it that would wake the thread that reads, nor from the client the driver waits for."""
    console, upstream = socket.socketpair()
    reader, writer = upstream.makefile("rb", buffering=0), upstream.makefile("wb", buffering=0)
    upstream.close()
    began = time.monotonic()
    run_human_relay_streams(
        io.BytesIO(_handshake()),
        io.BytesIO(),
        reader,  # type: ignore[arg-type]
        writer,  # type: ignore[arg-type]
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="lease-1",
        principal_id="alice",
        principal_role="operator",
        drive_update_interval_s=0.01,
        on_client_gone=lambda: writer.write(b"bye"),
    )
    assert time.monotonic() - began < 4
    assert not [thread.name for thread in threading.enumerate() if "vnc" in thread.name]
    with console:
        assert console.recv(100) == _handshake() + b"bye"


def test_a_writer_wakes_up_though_its_socket_is_half_shut() -> None:
    """macOS refuses to shut down both ways of a socket when one is shut already."""
    ours, theirs = socket.socketpair()
    interrupted = threading.Event()

    def fill() -> None:
        # Write on the same descriptor, independently of the file object
        # that hang_up closes. Only a socket shutdown can wake this writer.
        chunk = bytes(65_536)
        try:
            while True:
                ours.sendall(chunk)
        except OSError:
            interrupted.set()

    with ours, theirs, ours.makefile("wb", buffering=0) as writer:
        blocked = threading.Thread(target=fill, daemon=True)
        blocked.start()
        theirs.settimeout(5)
        assert theirs.recv(1) == b"\x00"
        theirs.shutdown(socket.SHUT_WR)
        hang_up(writer)  # type: ignore[arg-type]
        blocked.join(5)
        assert not blocked.is_alive()
        assert interrupted.is_set()
        assert writer.closed


def test_what_the_console_sends_after_its_client_is_gone_is_read() -> None:
    """Up to its own end, which comes once it was told that nothing more will be sent."""
    console, upstream = socket.socketpair()
    reader, writer = upstream.makefile("rb", buffering=0), upstream.makefile("wb", buffering=0)
    upstream.close()
    ended: list[bytes] = []

    def serve() -> None:
        got = b""
        while piece := console.recv(100):
            got += piece
        # More than any socket holds: it all goes through only if somebody reads it.
        console.sendall(bytes(8_000_000))
        console.close()
        ended.append(got)

    serving = threading.Thread(target=serve, daemon=True)
    serving.start()
    run_human_relay_streams(
        io.BytesIO(_handshake()),
        io.BytesIO(),
        reader,  # type: ignore[arg-type]
        writer,  # type: ignore[arg-type]
        can_inject=_policy_allow,
        session_id="s1",
        lease_id="lease-1",
        principal_id="alice",
        principal_role="operator",
        on_client_gone=lambda: writer.write(b"bye"),
    )
    serving.join(5)
    assert ended == [_handshake() + b"bye"]


def test_a_browser_that_takes_no_more_is_reported_once_and_the_console_read_on() -> None:
    told: list[bool] = []
    upstream = io.BytesIO(bytes(200_000))
    browser = io.BytesIO()
    browser.close()
    run_human_relay_streams(
        io.BytesIO(_handshake()),
        browser,
        upstream,
        io.BytesIO(),
        can_inject=None,
        session_id="s",
        lease_id="l",
        principal_id="p",
        principal_role="operator",
        on_upstream_eof=lambda: told.append(True),
    )
    assert told == [True]
    assert upstream.read() == b""
