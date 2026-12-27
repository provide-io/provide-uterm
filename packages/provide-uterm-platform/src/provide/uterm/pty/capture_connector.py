#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""
CaptureConnector — session connector fed by libuterm_capture.so.

No process is forked.  Instead the connector listens on a Unix socket that
``libuterm_capture.so`` (injected via LD_PRELOAD) connects to at shell startup.
Incoming frames are accumulated into a text buffer and exposed as snapshots.

Only CHANNEL_STDOUT (0x01) contributes to the visible screen; CHANNEL_STDIN
(0x02) and CHANNEL_CONNECT (0x03) frames are recorded in the analysis log.
CHANNEL_GEOMETRY (0x05), sent by whoever owns the pty, resizes the session as
reconfigure does and repaints it with a snapshot.

Config keys accepted in connector_config:
  socket_path       str    required — path of the Unix socket to listen on
                           (pam_uterm.so writes this as /run/uterm-cap-{pid}.sock)
  cols              int    terminal width hint (default 80)
  rows              int    terminal height hint (default 24)
  connect_timeout_s float  seconds to wait for capture lib to connect (default 5.0)
  stdin_socket_path str    optional — Unix socket path to forward browser keystrokes
                           to.  When set, handle_input() writes typed bytes there so
                           a listener can pipe them into the captured process's stdin.
  socket_mode       int    permissions socket_path is bound with: 0o600 (default) or
                           0o660.  The server sets it from pam.capture_socket_mode on
                           every capture session, over anything the stored config says.
"""

from __future__ import annotations

import asyncio
import codecs
import hashlib
import re
import time
from collections import deque
from pathlib import Path
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger

from provide.uterm.pty.capture import (
    CHANNEL_CONNECT,
    CHANNEL_GEOMETRY,
    CHANNEL_INPUT,
    CHANNEL_STATS,
    CHANNEL_STDIN,
    CHANNEL_STDOUT,
    OWNER_ONLY_SOCKET_MODE,
    CaptureSocket,
    check_socket_mode,
    parse_geometry,
    parse_input_path,
)

if TYPE_CHECKING:
    from collections.abc import Iterable

logger = get_logger(__name__)

_VALID_CONFIG_KEYS = frozenset(
    {
        "socket_path",
        "cols",
        "rows",
        "connect_timeout_s",
        "input_mode",
        "stdin_socket_path",
        "socket_mode",
    }
)


# A full clear: erase display, switch to the alternate screen, or full reset.
# A full-screen program begins every whole paint with one, so the output after
# the last of them is what draws the current screen from nothing.
_FULL_CLEAR = re.compile(r"\x1b\[2J|\x1b\[\?1049h|\x1bc")
# Bound on that output. A program that never clears again would otherwise grow it
# forever; past this, a replay starts mid-paint and settles at the next clear.
_REPLAY_MAX = 512 * 1024


def _validate_config(config: dict[str, Any]) -> None:
    unknown = set(config) - _VALID_CONFIG_KEYS
    if unknown:
        raise ValueError(f"unknown config keys for CaptureConnector: {sorted(unknown)}")
    if "socket_path" not in config:
        raise ValueError("CaptureConnector requires 'socket_path' in connector_config")


def _make_emulator(cols: int, rows: int) -> Any:
    """A terminal emulator to render the captured stream into, if pyte is present.

    The emulator is the ``provide-uterm[emulator]`` extra. Without it a capture
    session still works and its snapshot falls back to the raw output tail.
    """

    try:
        from provide.uterm.emulator import TerminalEmulator
    except ImportError:
        return None
    return TerminalEmulator(cols, rows, receive_encoding="utf-8")


# A capture session's id is ``pam-<user>-capture-<pid>-<tag>``. The pid is the
# login's pid — the one pam_uterm.so saw at open_session, which the session id
# carries so a later login reusing the same pid gets a different id. The 0x06
# input channel's peer check needs it: the producer announcing a keystroke
# socket must be that pid or a descendant of it.
_LOGIN_PID_RE = re.compile(r"pam-[^-]+-capture-(\d+)-")


def _login_pid_from_session_id(session_id: str) -> int | None:
    """Extract the login pid a capture session's id names, or None."""
    m = _LOGIN_PID_RE.match(session_id)
    if m is None:
        return None
    try:
        return int(m.group(1))
    except ValueError:
        return None


# The capture socket path is ``<dir>/uterm-cap-<pid>.sock``; the keystroke
# socket path the convention allows is the same with ``.sock`` replaced by
# ``.stdin.sock`` (Black Betty's ``remote_input_socket_from_capture_socket``).
# A producer that announces any other path is refused (capture_input_refused
# reason=path): the convention keeps the path out of a producer's choosing.
def _expected_stdin_socket_path(capture_socket: str) -> str:
    """The keystroke-socket path the convention allows for this capture socket."""
    if capture_socket.endswith(".sock"):
        return capture_socket[: -len(".sock")] + ".stdin.sock"
    return capture_socket + ".stdin.sock"


def _is_descendant_of(pid: int, ancestor: int, *, max_steps: int = 64) -> bool:
    """Whether *pid* is *ancestor* or a descendant of it, walking /proc.

    Walks ``/proc/<pid>/stat`` parent links (field 4 is ppid), at most
    *max_steps* steps. Returns True if *ancestor* is found in the chain, False
    otherwise (including when /proc is unavailable, e.g. on macOS).
    """
    if pid == ancestor:
        return True
    current = pid
    for _ in range(max_steps):
        try:
            with Path(f"/proc/{current}/stat").open() as f:
                content = f.read()
            # Field 2 (comm) is in parens and may contain spaces, so split on
            # the last ')' and parse the rest. rest[0] is state (field 3),
            # rest[1] is ppid (field 4).
            after_comm = content.rsplit(")", 1)
            if len(after_comm) != 2:
                return False
            rest = after_comm[1].split()
            if len(rest) < 2:
                return False
            ppid = int(rest[1])
        except (OSError, IndexError, ValueError):
            return False
        if ppid == ancestor:
            return True
        if ppid <= 1:
            # Reached init; no point walking further.
            return False
        current = ppid
    return False


def _register() -> None:
    try:
        from provide.uterm.server.connectors.registry import register_connector

        register_connector("pty_capture", CaptureConnector)  # type: ignore[arg-type]  # ty:ignore[invalid-argument-type]
    except ImportError:
        # The server package is optional; without it there is no connector registry to join.
        pass


class CaptureConnector:
    """
    SessionConnector impl that observes an LD_PRELOAD-captured shell.

    connector_type = "pty_capture"
    """

    def __init__(self, session_id: str, display_name: str, config: dict[str, Any]) -> None:
        _validate_config(config)

        self._session_id = session_id
        self._display_name = display_name
        self._socket_path: str = str(config["socket_path"])
        self._socket_mode = check_socket_mode(config.get("socket_mode", OWNER_ONLY_SOCKET_MODE))
        self._cols: int = int(config.get("cols", 80))
        self._rows: int = int(config.get("rows", 24))
        # The size the config last named. A PATCH that names it again is not
        # asking for it: the stored definition keeps the creation-time size
        # after a geometry frame corrects it, and a config replaced for another
        # reason would otherwise put the terminal back. See reconfigure.
        self._config_size = (self._cols, self._rows)
        self._connect_timeout: float = float(config.get("connect_timeout_s", 5.0))
        self._stdin_socket_path: str | None = (
            str(config["stdin_socket_path"]) if config.get("stdin_socket_path") else None
        )
        # The path the config named at construction (or via reconfigure). An
        # admin-set path wins over a 0x06 announcement: if this is not None,
        # 0x06 frames are a no-op. (Decision 2: "A stdin_socket_path an admin
        # sets in the config wins over an announcement, so today's PATCH keeps
        # working unchanged.")
        self._config_stdin_socket_path: str | None = self._stdin_socket_path

        self._capture: CaptureSocket | None = None
        self._connected = False
        # The screen the captured stream draws. The raw tail below is kept for
        # deployments without the emulator, and is what the snapshot falls back
        # to: as "the screen" it fails, because a program that redraws one line
        # -- a blinking cursor -- fills 64 KiB with that line alone.
        self._emulator = _make_emulator(self._cols, self._rows)
        # Output since the last full clear, replayed into a new emulator when the
        # size changes: see reconfigure.
        self._since_clear = ""
        # The rows that scrolled off the top of the screen, as plain text, for a
        # terminal's scrollback. Kept here rather than in the emulator, which a
        # resize replaces and replays into: a replay scrolls the same rows off
        # again. Empty until keep_scrollback asks for some.
        self._scrollback: deque[str] = deque(maxlen=0)
        self._watch_scrollback()
        # One decoder for the session's whole output stream: the shim sends each
        # write() as it happens, so a multibyte character can be split across two
        # frames. Decoding each frame on its own would turn both halves into
        # U+FFFD; this decoder holds the first half until the rest arrives, and
        # still replaces bytes that are genuinely invalid.
        self._decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self._buffer = ""
        self._pending = ""  # new bytes not yet streamed to the browser
        self._connect_log: list[str] = []
        self._stdin_count = 0
        self._shim_stats = ""
        self._stdin_writer: asyncio.StreamWriter | None = None

    async def start(self) -> None:
        self._capture = CaptureSocket(self._socket_path, mode=self._socket_mode)
        await self._capture.start()
        self._connected = True

    async def stop(self) -> None:
        await self._close_stdin_writer()
        if self._capture is not None:
            await self._capture.stop()
            self._capture = None
        self._connected = False

    def is_connected(self) -> bool:
        return self._connected

    async def poll_messages(self) -> list[dict[str, Any]]:
        if not self._connected or self._capture is None:
            return []
        changed = False
        size: tuple[int, int] | None = None
        # The keystroke-socket path a 0x06 input frame set, if one did.
        # False = no 0x06 frame this drain; None = withdraw (empty payload);
        # str = a path the convention accepts.
        new_stdin_socket_path: str | bool | None = False
        # Drain all immediately available frames without blocking
        while True:
            frame = self._capture.read_nowait()
            if frame is None:
                break
            if frame.channel == CHANNEL_STDOUT:
                self._pending += self._ingest_stdout(frame.data)
                changed = True
            elif frame.channel == CHANNEL_STDIN:
                self._stdin_count += 1
            elif frame.channel == CHANNEL_CONNECT:
                addr = frame.data.decode("utf-8", errors="replace")
                self._connect_log.append(addr)
                if len(self._connect_log) > 100:
                    self._connect_log = self._connect_log[-100:]
            elif frame.channel == CHANNEL_STATS:
                # What the shim could not deliver. Kept out of the screen buffer
                # and out of `changed`: it is the capture path describing itself,
                # not something the terminal drew.
                self._shim_stats = frame.data.decode("utf-8", errors="replace")[:200]
            elif frame.channel == CHANNEL_GEOMETRY:
                # The terminal's size, from whoever owns the pty. Malformed is
                # ignored: the frame's own length kept the stream in step.
                size = parse_geometry(frame.data) or size
            elif frame.channel == CHANNEL_INPUT:
                # The producer's keystroke-socket path. A stdin_socket_path an
                # admin set in the config wins over an announcement, so if the
                # config named one, the frame is a no-op.
                if self._config_stdin_socket_path is not None:
                    continue
                announced = parse_input_path(frame.data)
                if announced is None:
                    # Malformed: ignore the frame.
                    pass
                elif announced == "":
                    # Withdraw the path.
                    new_stdin_socket_path = None
                else:
                    # Validate the path convention: the capture socket with
                    # .sock replaced by .stdin.sock.
                    expected = _expected_stdin_socket_path(self._socket_path)
                    if announced != expected:
                        logger.warning(
                            "capture_input_refused reason=path announced=%s expected=%s",
                            announced,
                            expected,
                        )
                    elif frame.peer_pid is None:
                        # Platform without SO_PEERCRED (macOS) or the getsockopt
                        # failed. The ARD refuses 0x06 with reason=peer_unverifiable;
                        # stdin_socket_path set by an admin still works there.
                        logger.warning("capture_input_refused reason=peer_unverifiable")
                    else:
                        login_pid = _login_pid_from_session_id(self._session_id)
                        if login_pid is None or not _is_descendant_of(frame.peer_pid, login_pid):
                            logger.warning(
                                "capture_input_refused reason=peer_mismatch peer_pid=%d login_pid=%s",
                                frame.peer_pid,
                                login_pid,
                            )
                        else:
                            new_stdin_socket_path = announced
        # Applied once, after the drain: a resize re-emulates everything since
        # the last clear, and that replay covers output drawn after the frame
        # too, so a burst of sizes costs one replay rather than one each.
        resized = False
        if size is not None and size != (self._cols, self._rows):
            self._apply_size(*size)
            resized = True
        # Apply the 0x06 announcement, if one arrived and changed the path.
        if new_stdin_socket_path is not False:
            self._stdin_socket_path = new_stdin_socket_path if isinstance(new_stdin_socket_path, str) else None
            # The next keystroke connects to the new socket (or no socket, if
            # the path was withdrawn). Close any open writer so it reconnects.
            if self._stdin_writer is not None:
                self._stdin_writer.close()
                self._stdin_writer = None
        messages: list[dict[str, Any]] = []
        if changed and self._pending:
            data, self._pending = self._pending, ""
            messages.append({"type": "term", "data": data})
        if resized:
            # After the output, which the snapshot already contains: a viewer
            # handed it after the repaint would draw it twice. The snapshot is
            # how every viewer learns the size -- it carries cols and rows.
            messages.append(self._snapshot())
        return messages

    def reconfigure(self, config: dict[str, Any]) -> bool:
        """Apply a new configuration to the running connector, if it can be.

        Whoever creates a capture session (PAM) knows only the socket the shim
        writes to; the keystroke socket and the terminal size arrive later, from
        whoever owns the session. Those apply in place. A different capture
        socket cannot: the program is writing to the one already bound, so that
        answers False and is left for a restart. So does a different mode for
        it, which only a rebind can give the socket.
        """

        # Everything that can reject the config runs before anything changes:
        # a rejected config must leave the running connector as it was (the
        # registry turns the ValueError/TypeError into a 422 and keeps the stored
        # definition). connect_timeout_s is parsed only to validate it -- a value
        # the constructor cannot parse would fail the next start.
        _validate_config(config)
        cols, rows = int(config.get("cols", self._cols)), int(config.get("rows", self._rows))
        float(config.get("connect_timeout_s", self._connect_timeout))
        socket_mode = check_socket_mode(config.get("socket_mode", OWNER_ONLY_SOCKET_MODE))
        if str(config["socket_path"]) != self._socket_path or socket_mode != self._socket_mode:
            return False
        stdin_socket_path = str(config["stdin_socket_path"]) if config.get("stdin_socket_path") else None
        # Compared with what the last config said, not with the path in use: that
        # may be an announced one, which a config that never named a path keeps.
        if stdin_socket_path != self._config_stdin_socket_path:
            self._stdin_socket_path = stdin_socket_path
            # An admin PATCH that names a path wins over any 0x06 announcement
            # (and one that clears it lets 0x06 set one again).
            self._config_stdin_socket_path = stdin_socket_path
            # The next keystroke connects to the new socket.
            if self._stdin_writer is not None:
                self._stdin_writer.close()
                self._stdin_writer = None
        if (cols, rows) != self._config_size:
            self._config_size = (cols, rows)
            if (cols, rows) != (self._cols, self._rows):
                self._apply_size(cols, rows)
        return True

    def _apply_size(self, cols: int, rows: int) -> None:
        """Take a new terminal size: from reconfigure, or a geometry frame."""

        self._cols, self._rows = cols, rows
        if self._emulator is not None:
            # Not resize(): what was drawn for the real size and clipped by
            # the old one is gone from the old screen. Redraw it from what the
            # program sent since it last cleared -- PAM creates the session
            # before anyone knows its size, so the screen starts at a default
            # the program never drew for.
            self._emulator = _make_emulator(cols, rows)
            self._emulator.process(self._since_clear.encode("utf-8"))
            self._watch_scrollback()

    def _watch_scrollback(self) -> None:
        """Take the rows the live stream scrolls away into the scrollback.

        Called once the emulator holds what it was replayed, never before: the
        rows a replay scrolls off are in the scrollback already.
        """
        if self._emulator is not None:
            # None when none is kept: a row is not rendered only to be dropped.
            self._emulator.set_scrollback_sink(self._scrollback.append if self._scrollback.maxlen else None)

    def keep_scrollback(self, lines: int, rows: Iterable[str] = ()) -> None:
        """Keep up to *lines* rows of scrollback (0 keeps none), starting from *rows*, the newest kept.

        *rows* is the scrollback this session had kept before this connector
        started: a connector started again, or after a restart, carries it on.
        """
        self._scrollback = deque(rows, maxlen=lines)
        self._watch_scrollback()

    def scrollback(self) -> list[str]:
        """The rows that scrolled off the top of the screen, oldest first."""
        return list(self._scrollback)

    def restore_screen(self, screen: str, cols: int, rows: int) -> None:
        """Start from a screen this session showed before the server restarted.

        *screen* is a snapshot's ``screen`` (``ansi_screen()``), which a fresh
        emulator of its size paints back exactly; its rows are joined with LF,
        which a terminal reads as a line feed alone, so they are painted with
        CRLF. The painted text also stands in for the output since the last
        clear, so a resize before the program next clears redraws it.
        """
        painted = screen.replace("\n", "\r\n")
        self._cols, self._rows = cols, rows
        self._buffer = painted[-65536:]
        self._since_clear = painted[-_REPLAY_MAX:]
        self._emulator = _make_emulator(cols, rows)
        if self._emulator is not None:
            self._emulator.process(painted.encode("utf-8"))
        self._watch_scrollback()

    def _ingest_stdout(self, data: bytes) -> str:
        """Take one chunk of captured output into the screen; return it for streaming."""

        raw = self._decoder.decode(data)
        # Normalize bare \n → \r\n: DYLD capture bypasses the PTY ONLCR
        # driver, so xterm.js would advance cursor down without a CR.
        text = raw.replace("\r\n", "\n").replace("\n", "\r\n")
        self._buffer += text
        if len(self._buffer) > 65536:
            self._buffer = self._buffer[-65536:]
        if self._emulator is not None:
            self._emulator.process(text.encode("utf-8"))
        clears = list(_FULL_CLEAR.finditer(text))
        if clears:
            self._since_clear = text[clears[-1].start() :]
        else:
            self._since_clear = (self._since_clear + text)[-_REPLAY_MAX:]
        return text

    async def handle_input(self, data: str) -> list[dict[str, Any]]:
        if self._stdin_socket_path:
            await self._forward_stdin(data.encode("utf-8", errors="replace"))
        return []

    async def _forward_stdin(self, data: bytes) -> None:
        """Forward keystrokes to the stdin socket over an asyncio Unix stream.

        Lazy-connects, then writes + drains; on error reconnects and retries once.
        An asyncio stream (rather than a blocking ``socket.sendall``) keeps a slow
        or dead peer from stalling the event loop on a keystroke.
        """
        for _attempt in range(2):
            if self._stdin_writer is None:
                try:
                    self._stdin_writer = (await asyncio.open_unix_connection(self._stdin_socket_path))[1]
                except OSError:
                    return
            try:
                self._stdin_writer.write(data)
                await self._stdin_writer.drain()
                return
            except OSError:
                await self._close_stdin_writer()

    async def _close_stdin_writer(self) -> None:
        """Close the stdin stream writer, swallowing teardown errors."""
        if self._stdin_writer is None:
            return
        self._stdin_writer.close()
        try:
            await self._stdin_writer.wait_closed()
        except OSError:
            # The peer already went away; the writer is discarded below either way.
            pass
        self._stdin_writer = None

    async def handle_control(self, action: str) -> list[dict[str, Any]]:
        return []

    async def get_snapshot(self) -> dict[str, Any]:
        return self._snapshot()

    async def set_mode(self, mode: str) -> list[dict[str, Any]]:
        # Announce the mode asked for. The hub applies the hello's mode, so
        # answering "open" regardless overrode a session defined as hijack --
        # left over from when a capture had no input path and the mode could
        # not matter. With stdin_socket_path it has one, and hijack is what
        # gives a single viewer the lease.
        return [{"type": "worker_hello", "input_mode": mode}]

    async def clear(self) -> list[dict[str, Any]]:
        self._buffer = ""
        self._pending = ""
        self._since_clear = ""
        self._scrollback.clear()
        if self._emulator is not None:
            self._emulator.reset()
        return [{"type": "term", "data": ""}]

    async def get_analysis(self) -> str:
        return (
            f"CaptureConnector socket={self._socket_path!r} "
            f"connected={self._connected} buffer_len={len(self._buffer)} "
            f"stdin_keystrokes={self._stdin_count} "
            f"outbound_connections={len(self._connect_log)} "
            f"shim[{self._shim_stats or 'no report yet'}]"
            + (f" recent_connect={self._connect_log[-1]!r}" if self._connect_log else "")
        )

    def _snapshot(self) -> dict[str, Any]:
        cursor = {"x": 0, "y": 0}
        if self._emulator is not None:
            # The rendered screen, colours included: the browser element clears
            # its terminal and writes this, so it must be a whole screen, not a
            # stretch of the history that drew one.
            screen = self._emulator.ansi_screen()
            cursor = dict(self._emulator.get_snapshot()["cursor"])
        else:
            screen = self._buffer
        return {
            "type": "snapshot",
            "screen": screen,
            # x/y, not row/col: that is what the snapshot frame contract and
            # every other connector use, and what the terminal element reads.
            "cursor": cursor,
            "cols": self._cols,
            "rows": self._rows,
            # Non-cryptographic change-detection hash; `usedforsecurity=False`
            # is the canonical way to tell bandit/ruff and Python itself
            # that this is not a security boundary. Drops the orphan `nosec`
            # annotation that previously didn't match any active rule id.
            "screen_hash": hashlib.md5(screen.encode(), usedforsecurity=False).hexdigest(),
            "cursor_at_end": True,
            "has_trailing_space": False,
            # None, not False. The wire contract is a dict of detector output or
            # nothing at all, so a bool fails validation in the hub's frame
            # builder and the snapshot is dropped before any browser sees it —
            # which left a hijacked terminal blank until something repainted it.
            "prompt_detected": None,
            "ts": time.time(),
        }


_register()
