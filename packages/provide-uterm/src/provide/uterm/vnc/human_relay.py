#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Bidirectional human VNC stream relay (browser ↔ upstream RFB).

Pumps upstream→browser as raw bytes and browser→upstream through
:func:`filter_rfb_client_input` so KeyEvent / PointerEvent / ClientCutText
are gated on ``can_inject``. A missing inject callback fails closed (drops
inject messages) — same semantics as the Go ``ServeHumanRelay`` path.
"""

from __future__ import annotations

import contextlib
import io
import socket
import struct
import threading
from typing import TYPE_CHECKING, BinaryIO, Protocol

from provide.telemetry import get_logger
from provide.uterm.vnc.rfb_filter import CanInjectFn, filter_rfb_client_input

if TYPE_CHECKING:
    from collections.abc import Callable

logger = get_logger(__name__)


class SupportsFileno(Protocol):
    """What has a descriptor: a socket, or a stream over one."""

    def fileno(self) -> int: ...


_PUMP_CHUNK = 65_536
_JOIN_TIMEOUT_S = 5.0
# How long a console may take to close its end once nobody watches it any more.
_CONSOLE_CLOSE_S = 1.0

# Default cadence for the update-driver (see run_human_relay_streams'
# drive_update_interval_s). ~25 requests/s keeps motion smooth without flooding
# the upstream; x11vnc coalesces to actual damage so idle screens stay cheap.
DEFAULT_UPDATE_DRIVE_INTERVAL_S = 0.04
# Incremental FramebufferUpdateRequest for the whole surface (u16 max w/h; the
# RFB server clamps to the real framebuffer). Injected to keep an animating
# upstream streaming to clients (e.g. noVNC) that only ever send one full request.
_DRIVE_FBUR = struct.pack(">BBHHHH", 3, 1, 0, 0, 0xFFFF, 0xFFFF)
_DRIVE_HANDSHAKE_WAIT_S = 10.0


def shut_down(stream: SupportsFileno, *ways: int) -> bool:
    """Shut down the socket behind *stream*; false without a descriptor, as a ``BytesIO`` has none.

    Each way for itself: macOS refuses to shut down both of a socket that has
    been shut down in one, and a thread that is writing to it sleeps on.
    """
    try:
        fd = stream.fileno()
    except (AttributeError, io.UnsupportedOperation, OSError, ValueError):
        return False
    for way in ways:
        # Best-effort: a pipe has no such call, and a socket may be closed already.
        with contextlib.suppress(OSError):
            same = socket.socket(fileno=fd)
            try:
                same.shutdown(way)
            finally:
                same.detach()
    return True


def hang_up(stream: BinaryIO) -> None:
    """End the connection behind *stream* and wake whoever is reading from it.

    Closing a socket does not wake a thread that reads from it, and a console
    with a picture that stands still sends nothing. A stream without a
    descriptor, such as a ``BytesIO``, is left alone.
    """
    if shut_down(stream, socket.SHUT_RD, socket.SHUT_WR):
        with contextlib.suppress(OSError):
            stream.close()


def run_human_relay_streams(
    browser_r: BinaryIO,
    browser_w: BinaryIO,
    upstream_r: BinaryIO,
    upstream_w: BinaryIO,
    *,
    can_inject: CanInjectFn | None,
    session_id: str,
    lease_id: str,
    principal_id: str,
    principal_role: str,
    on_upstream_eof: Callable[[], None] | None = None,
    on_client_gone: Callable[[], None] | None = None,
    drive_update_interval_s: float | None = None,
) -> None:
    """Relay RFB between browser and upstream streams until either side EOFs.

    * Upstream → browser: chunked byte pump with flush-per-write (live RFB
      peers send data without EOF; buffered makefiles must be opened with
      ``buffering=0`` at the socket boundary).
    * Browser → upstream: :func:`filter_rfb_client_input` (handshake pass-through;
      inject types gated). ``can_inject is None`` fails closed.

    *drive_update_interval_s*, if set (> 0), starts an update-driver thread that
    injects an incremental ``FramebufferUpdateRequest`` upstream every interval,
    starting once the client has sent its first update request (so the client's
    pixel format is already upstream). This keeps an animating upstream streaming
    to clients that request only one full update and then go silent (noVNC does
    exactly this — without the driver the mirror freezes on frame 1). The driver
    and the browser→upstream filter share a write lock so their writes to
    ``upstream_w`` never interleave mid-message.

    Runs the upstream pump on a daemon thread so both directions progress
    concurrently (socketpair / live sockets). Safe with sequential ``BytesIO``
    fixtures when each side is fully pre-buffered.

    *on_upstream_eof*, if given, is invoked (from the pump thread) once the
    upstream side is fully drained and EOFs/errors. The owner uses it to tear
    down the browser side — otherwise the browser→upstream filter stays parked
    reading an idle browser forever, hanging the relay after the VNC server has
    already gone away.

    *on_client_gone*, if given, is invoked once nothing of the client comes any
    more, while *upstream_w* can still be written to. The upstream is then told
    that nothing more comes, and read until it closes too: a connection that is
    closed with something still to read is reset, and a reset takes with it what
    was written last. One that has not closed within a second is cut off.
    """
    pump_errors: list[BaseException] = []

    def _signal_eof() -> None:
        if on_upstream_eof is not None:
            try:
                on_upstream_eof()
            except Exception as cb_exc:
                # Callback must never kill the pump thread.
                logger.debug("vnc_upstream_eof_callback_error error=%s", type(cb_exc).__name__)

    def _pump_upstream() -> None:
        # Chunked read + flush-per-write: live RFB peers send ProtocolVersion
        # then wait (no EOF). shutil.copyfileobj alone can leave makefile
        # write buffers unflushed until the upstream closes, so the browser
        # never sees the banner. Flush after every successful write.
        try:
            while chunk := upstream_r.read(_PUMP_CHUNK):
                browser_w.write(chunk)
                flush = getattr(browser_w, "flush", None)
                if callable(flush):
                    flush()
        except BaseException as exc:
            pump_errors.append(exc)
            logger.debug("vnc_upstream_pump_error error=%s", type(exc).__name__)
        # The relay session is over: the upstream is done, or the browser takes
        # nothing more. Signal the owner so it can tear down the browser side,
        # which is otherwise parked reading browser input forever when the
        # browser sits idle. Fires only after the browser got all it could get.
        _signal_eof()
        # Whatever the upstream still sends is read and dropped, see above.
        with contextlib.suppress(Exception):
            while upstream_r.read(_PUMP_CHUNK):
                pass

    write_lock = threading.Lock()
    client_ready = threading.Event()
    stop_driver = threading.Event()
    drive = drive_update_interval_s is not None and drive_update_interval_s > 0

    def _drive_updates(interval: float) -> None:
        # Wait until the client has sent its first update request (so its
        # SetPixelFormat/SetEncodings are already upstream), then poll on a timer.
        if not client_ready.wait(timeout=_DRIVE_HANDSHAKE_WAIT_S):
            return
        while not stop_driver.is_set():
            try:
                # upstream_w is unbuffered (buffering=0), so the write lands
                # without an explicit flush — same contract the filter relies on.
                with write_lock:
                    upstream_w.write(_DRIVE_FBUR)
            except BaseException as exc:  # upstream closed / shutdown race
                logger.debug("vnc_update_driver_stopped error=%s", type(exc).__name__)
                return
            stop_driver.wait(interval)

    pump = threading.Thread(target=_pump_upstream, name="vnc-human-relay-upstream", daemon=True)
    pump.start()
    driver: threading.Thread | None = None
    if drive:
        driver = threading.Thread(
            target=_drive_updates,
            args=(float(drive_update_interval_s),),  # type: ignore[arg-type]
            name="vnc-human-relay-driver",
            daemon=True,
        )
        driver.start()
    try:
        filter_rfb_client_input(
            upstream_w,
            browser_r,
            can_inject=can_inject,
            session_id=session_id,
            lease_id=lease_id,
            principal_id=principal_id,
            principal_role=principal_role,
            dst_lock=write_lock,
            on_client_ready=client_ready.set,
        )
        with write_lock:
            flush_up = getattr(upstream_w, "flush", None)
            if callable(flush_up):
                flush_up()
    finally:
        # Stop the driver first so it can't write to a stream we're tearing down.
        stop_driver.set()
        # It may still be waiting for a client that never asked for anything.
        client_ready.set()
        if driver is not None:
            driver.join(timeout=_JOIN_TIMEOUT_S)
        if on_client_gone is not None:
            on_client_gone()
        # Unblock a stuck FD-backed pump without clobbering BytesIO fixtures.
        hang_up(browser_w)
        shut_down(upstream_w, socket.SHUT_WR)
        pump.join(timeout=_CONSOLE_CLOSE_S)
        hang_up(upstream_r)
        pump.join(timeout=_JOIN_TIMEOUT_S)

    # Upstream pump errors are almost always shutdown races (closed pipe).
    # Log them; the filter path is the authoritative result.
    for exc in pump_errors:
        if isinstance(exc, (OSError, ValueError)):
            logger.debug("vnc_upstream_pump_shutdown error=%s", type(exc).__name__)
            continue
        raise exc
