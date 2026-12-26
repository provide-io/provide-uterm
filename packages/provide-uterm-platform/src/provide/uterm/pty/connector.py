#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import asyncio
import codecs
import contextlib
import errno
import fcntl
import hashlib
import os
import pty
import shutil
import signal
import struct
import sys
import tempfile
import termios
import time
from pathlib import Path
from typing import Any

from provide.telemetry import get_logger

from provide.uterm.pty._build import get_capture_lib_path
from provide.uterm.pty._validate import (
    validate_command,
    validate_env,
    validate_username,
)
from provide.uterm.pty.capture import CaptureSocket
from provide.uterm.pty.environment import child_environment
from provide.uterm.pty.pam import PamSession
from provide.uterm.pty.uid_map import ResolvedUser, UidMap

logger = get_logger(__name__)

_VALID_CONFIG_KEYS = frozenset(
    {
        "command",
        "args",
        "username",
        "password",
        "run_as",
        "run_as_uid",
        "run_as_gid",
        "env",
        "inject",
        "cols",
        "rows",
        "input_mode",
    }
)

_VALID_MODES = frozenset({"open", "hijack"})

# Grace window granted in stop() to a child that outlived SIGHUP + PTY EOF before
# escalating to SIGKILL: poll up to ``_STOP_GRACE_POLLS`` times, sleeping
# ``_STOP_GRACE_POLL_S`` between non-blocking reaps (≈1s total). Lets the child run
# its hangup path — flush shell history, remove editor swap files — instead of
# being force-killed the instant it hasn't exited yet. Mirrors the manager tier's
# graceful SIGTERM→wait→SIGKILL escalation (manager/process_impl _stop_process_tree).
_STOP_GRACE_POLLS = 20
_STOP_GRACE_POLL_S = 0.05

# Why a program could not be run that may be gone the next time: no room for another.
_MAY_PASS = frozenset({errno.EAGAIN, errno.ENOMEM})

# Input that waits for a program to read it. What does not fit is dropped.
_MAX_WAITING_INPUT = 1024 * 1024


def _register() -> None:
    import sys

    try:
        from provide.uterm.server.connectors.registry import register_connector

        register_connector("pty", PTYConnector)  # type: ignore[arg-type]  # ty:ignore[invalid-argument-type]
    except ImportError:
        return
    # connectors/__init__.py computes KNOWN_CONNECTOR_TYPES at import time; if it
    # ran before _register() completed (circular import), refresh it now.
    connectors = sys.modules.get("provide.uterm.server.connectors")
    if connectors is not None and hasattr(connectors, "KNOWN_CONNECTOR_TYPES"):
        from provide.uterm.server.connectors.registry import registered_types

        setattr(connectors, "KNOWN_CONNECTOR_TYPES", registered_types())  # noqa: B010


class PTYConnector:
    """
    Local PTY connector.  connector_type="pty"

    Authenticates (optionally) via PAM, resolves uid/gid via UidMap,
    forks a child in a PTY as the resolved user, and supervises it.

    All config parameters are validated before any system call.
    """

    def __init__(self, session_id: str, display_name: str, config: dict[str, Any]) -> None:
        unknown = set(config) - _VALID_CONFIG_KEYS
        if unknown:
            raise ValueError(f"unknown config keys for PTYConnector: {sorted(unknown)}")
        if "command" not in config:
            raise ValueError("PTYConnector requires 'command' in connector_config")

        # Validate all inputs before storing anything
        validate_command(config["command"])
        if config.get("username"):
            validate_username(config["username"])
        if config.get("env"):
            validate_env(config["env"])
        if config.get("input_mode") is not None and str(config["input_mode"]) not in _VALID_MODES:
            raise ValueError(f"invalid input_mode {config['input_mode']!r}: must be one of {sorted(_VALID_MODES)}")

        self._session_id = session_id
        self._display_name = display_name
        self._command: str = config["command"]
        self._args: list[str] = list(config.get("args") or [])
        self._username: str | None = config.get("username")
        self._password: str | None = config.get("password")
        self._run_as: str | int | None = config.get("run_as")
        self._run_as_uid: int | None = config.get("run_as_uid")
        self._run_as_gid: int | None = config.get("run_as_gid")
        self._extra_env: dict[str, str] = dict(config.get("env") or {})
        self._inject: bool = bool(config.get("inject", False))  # pragma: no mutate
        self._cols: int = int(config.get("cols", 80))
        self._rows: int = int(config.get("rows", 24))
        self._input_mode: str = str(config.get("input_mode", "open"))

        self._uid_map = UidMap()
        self._master_fd: int | None = None
        # The child's end of the terminal, open here too for as long as the child is
        # there: macOS drops the last output of a program 0.6 s after its end when
        # nobody has read it and nobody else has the terminal open.
        self._slave_fd: int | None = None
        self._child_pid: int | None = None
        self._connected = False
        # Somebody holds the hijack. That stops nothing here: the hub lets only the
        # holder type then, who types to this program and reads what it answers.
        self._paused = False
        # Tier-A output backpressure: when the hub/DO signals ``flow_pause`` we stop
        # reading the PTY master so the kernel buffer fills and the child blocks on
        # write() (XOFF).
        # See docs/ard-cloudflare-backpressure.md.
        self._flow_paused = False
        self._buffer = ""
        # Typed, and not taken in by the terminal yet: it holds a few KB until the
        # program reads them.
        self._input = bytearray()
        # Persistent incremental UTF-8 decoder: os.read(..., 4096) can split a
        # multibyte sequence at the read boundary. A per-call
        # bytes.decode(errors="replace") would turn each fragment into U+FFFD and
        # permanently corrupt the character; the incremental decoder instead
        # holds trailing partial bytes internally and emits the completed
        # codepoint on the next decode. errors="replace" is retained so genuine
        # garbage still surfaces as U+FFFD.
        self._decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self._capture_socket: CaptureSocket | None = None
        self._capture_tmpdir: str | None = None
        self._pam: PamSession | None = None

    async def start(self) -> None:
        """Run the program.

        Raises:
            ValueError: If it cannot be run, now or later, or what is configured is no use.
        """
        try:
            await self._start()
        except Exception:
            await self.stop()  # nobody else has it, and it may hold a terminal and a login
            raise

    async def _start(self) -> None:
        pam_env: dict[str, str] = {}

        if self._username and self._password:
            if os.geteuid() != 0:  # nosec B101  # deliberate privilege check
                raise PermissionError("user-switching via PAM requires the server to run as root")
            self._pam = PamSession()
            self._pam.authenticate(self._username, self._password)
            self._pam.acct_mgmt()
            self._pam.open_session()
            pam_env = self._pam.get_env()

        resolved: ResolvedUser | None = None  # pragma: no mutate
        if self._username or self._run_as is not None or self._run_as_uid is not None:
            resolved = self._uid_map.resolve(
                self._username or "",
                run_as=self._run_as,
                run_as_uid=self._run_as_uid,
                run_as_gid=self._run_as_gid,
            )

        capture_path: str | None = None  # pragma: no mutate
        if self._inject:
            # mkdtemp creates a secure directory owned by the current user (mode 0700)
            self._capture_tmpdir = tempfile.mkdtemp(prefix="uterm-cap-")  # nosec B108
            capture_path = str(Path(self._capture_tmpdir) / "cap.sock")
            self._capture_socket = CaptureSocket(capture_path)
            await self._capture_socket.start()

        library = get_capture_lib_path() if capture_path else None
        env = child_environment(
            os.environ,
            pam=pam_env,
            user=resolved,
            configured=self._extra_env,
            capture_socket=capture_path,
            capture_library=str(library) if library else None,
            platform=sys.platform,
        )

        master_fd, slave_fd = pty.openpty()
        fl = fcntl.fcntl(master_fd, fcntl.F_GETFL)
        fcntl.fcntl(master_fd, fcntl.F_SETFL, fl | os.O_NONBLOCK)

        rows, cols = (min(max(cells, 0), 0xFFFF) for cells in (self._rows, self._cols))
        fcntl.ioctl(slave_fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))

        # Disable local echo: input written by the server is not reflected back
        # in the master's read stream (the frontend renders its own echo).
        attrs = termios.tcgetattr(slave_fd)
        attrs[3] &= ~termios.ECHO  # lflags: clear ECHO bit
        termios.tcsetattr(slave_fd, termios.TCSANOW, attrs)

        # Closed by the program's start, or told why there was none.
        refusal, refused = os.pipe()
        pid = os.fork()  # nosec B110  # deliberate fork for PTY supervision
        # pragma: no mutate on the discriminator — mutating ``pid == 0`` to
        # ``pid != 0`` runs the child path (exec/_exit) in the *parent* process,
        # which hangs the mutant under test (reported as a timeout, not an
        # assertable failure). The real-fork integration tests verify the actual
        # child-execs / parent-supervises split.
        if pid == 0:  # pragma: no cover - fork-child path (coverage runs in parent only)  # pragma: no mutate
            # ── child ──────────────────────────────────────────────────────
            self._child_exec(master_fd, slave_fd, resolved, env, refused)
        else:
            # ── parent ─────────────────────────────────────────────────────
            self._master_fd = master_fd
            self._slave_fd = slave_fd
            self._child_pid = pid
            os.close(refused)
            try:
                why = os.read(refusal, 16)  # pragma: no mutate
            finally:
                os.close(refusal)
            if why:
                number = int(why)
                error = RuntimeError if number in _MAY_PASS else ValueError
                raise error(f"cannot run {self._command}: {os.strerror(number).lower()}")
            self._connected = True

    def _child_exec(
        self,
        master_fd: int,
        slave_fd: int,
        resolved: ResolvedUser | None,
        env: dict[str, str],
        refused: int,
    ) -> None:
        """Post-fork child body: set up the controlling tty, drop privileges,
        and exec the target command. *refused* takes the errno of what fails.

        The entire body is wrapped in a ``BaseException`` catch-all because a
        raise from any step (e.g. ``setgid``/``setuid`` denied, ``execve`` on a
        missing command) must terminate the child with ``os._exit(127)`` — never
        unwind into inherited parent ``atexit``/buffered-IO handlers, which would
        run them twice and corrupt parent state.
        """
        try:
            os.close(master_fd)
            os.setsid()
            fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)
            os.dup2(slave_fd, 0)
            os.dup2(slave_fd, 1)
            os.dup2(slave_fd, 2)
            if slave_fd > 2:  # pragma: no mutate
                os.close(slave_fd)

            if resolved:
                os.setgid(resolved.gid)  # nosec B104  # deliberate privilege drop
                os.initgroups(resolved.name, resolved.gid)
                os.setuid(resolved.uid)  # nosec B104  # deliberate privilege drop

            argv = [self._command, *self._args]
            os.execve(self._command, argv, env)  # noqa: S606  # nosec B606  # validated absolute path
        except BaseException as exc:
            try:
                os.write(refused, str(getattr(exc, "errno", None) or errno.EINVAL).encode())
            finally:
                os._exit(127)
        os._exit(127)  # pragma: no cover - post-execve fallback (unreachable on success)

    def _close_master(self) -> None:
        """Close the PTY master fd if open and clear the handle (idempotent)."""
        self._master_fd = self._closed(self._master_fd)

    def _close_slave(self) -> None:
        """Close the server's copy of the child's end if open (idempotent)."""
        self._slave_fd = self._closed(self._slave_fd)

    @staticmethod
    def _closed(fd: int | None) -> None:
        if fd is not None:
            # Best-effort close during teardown; an already-closed fd is fine.
            with contextlib.suppress(OSError):
                os.close(fd)

    def _child_has_ended(self) -> bool:
        if self._child_pid is not None:
            # Without a child by that pid it was reaped elsewhere.
            with contextlib.suppress(ChildProcessError):
                if os.waitpid(self._child_pid, os.WNOHANG)[0] == 0:
                    return False
            self._child_pid = None  # its pid may be another program's from now on
        return True

    async def stop(self) -> None:
        if self._child_pid is not None:
            try:
                os.kill(self._child_pid, signal.SIGHUP)
            except (ProcessLookupError, PermissionError):
                # The child already exited (or is not ours to signal); the reaping below handles it.
                pass
            # Close master fd first so the slave side receives HUP, then wait
            # with WNOHANG. If the child hasn't exited yet escalate to SIGKILL
            # and do a final blocking wait so no zombie is left behind. A zombie
            # child of the mutmut stats/clean-run phase would be caught by the
            # mutmut fork loop's os.wait() as an unregistered PID → KeyError.
            # The slave last: a program that has ended may still wait for its
            # output to be read, and closing the master ends that.
            self._close_master()
            self._close_slave()
            try:
                pid_reaped, _ = os.waitpid(self._child_pid, os.WNOHANG)
            except ChildProcessError:
                pid_reaped = self._child_pid  # already gone  # pragma: no mutate
            if pid_reaped == 0:
                # Child outlived SIGHUP + PTY EOF. Grant a grace window for it to
                # run its hangup path (flush shell history, clean editor swap
                # files) before force-killing. The fast WNOHANG above keeps an
                # already-exited child (the common user-initiated exit) at zero
                # added latency; only a still-live child pays the grace.
                pid_reaped = await self._reap_within_grace(self._child_pid)
            if pid_reaped == 0:
                # Still alive after the grace window — escalate to SIGKILL then block-wait
                try:
                    os.kill(self._child_pid, signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    # The child already exited (or is not ours to signal); waitpid below still reaps it.
                    pass
                try:
                    os.waitpid(self._child_pid, 0)
                except ChildProcessError:
                    # Already reaped (e.g. by a SIGCHLD handler); there is nothing left to wait for.
                    pass
            self._child_pid = None

        self._close_master()
        self._close_slave()

        if self._capture_socket is not None:
            await self._capture_socket.stop()
            self._capture_socket = None

        if self._capture_tmpdir is not None:
            shutil.rmtree(self._capture_tmpdir, ignore_errors=True)  # pragma: no mutate
            self._capture_tmpdir = None

        if self._pam is not None:
            self._pam.close_session()
            self._pam = None

        self._connected = False

    async def _reap_within_grace(self, pid: int) -> int:
        """Poll-reap *pid* over the grace window; return the reaped pid or ``0``.

        Sleeps ``_STOP_GRACE_POLL_S`` between non-blocking ``waitpid`` checks, up
        to ``_STOP_GRACE_POLLS`` times, so a child that voluntarily exits after
        SIGHUP/EOF is reaped without SIGKILL and the caller escalates the instant
        the budget is exhausted. Returns the child's pid if it exits (or was
        already reaped) and ``0`` if it is still alive after the window — matching
        ``waitpid(WNOHANG)``'s convention so the caller's ``== 0`` check is uniform.
        """
        for _ in range(_STOP_GRACE_POLLS):
            await asyncio.sleep(_STOP_GRACE_POLL_S)
            try:
                reaped, _ = os.waitpid(pid, os.WNOHANG)
            except ChildProcessError:
                return pid  # reaped elsewhere
            if reaped != 0:
                return reaped
        return 0

    def is_connected(self) -> bool:
        return self._connected and self._master_fd is not None

    async def poll_messages(self) -> list[dict[str, Any]]:
        if self._write_input():
            return [self._snapshot()]
        if not self.is_connected() or self._flow_paused or not self._take_output():
            return []
        return [self._snapshot()]

    def _take_output(self) -> bool:
        """Put what the child has printed on the screen, and say whether that was anything."""
        data = self._read_master()
        # Incremental decode so a multibyte sequence split across reads is
        # not corrupted into U+FFFD (the decoder buffers partial bytes).
        self._buffer = (self._buffer + self._decoder.decode(data))[-32768:]
        return bool(data)

    async def handle_input(self, data: str) -> list[dict[str, Any]]:
        typed = data.encode(errors="replace")
        if len(self._input) + len(typed) > _MAX_WAITING_INPUT:
            logger.warning("pty_input_dropped session_id=%s bytes=%d", self._session_id, len(typed))
        elif self.is_connected():
            self._input += typed
            self._write_input()
        return [self._snapshot()]

    def _write_input(self) -> bool:
        """Write what the terminal takes in; the rest waits for the next poll.

        Returns whether the write found the child gone and its last output was taken.
        """
        master_fd = self._master_fd
        if master_fd is None or not self._connected:
            return False
        while self._input:
            try:
                written = os.write(master_fd, bytes(self._input[:4096]))  # pragma: no mutate
            except BlockingIOError:
                return False
            except OSError:
                # The PTY master flips to EIO/EPIPE the instant the child exits.
                # Mirror _read_master: mark disconnected instead of letting the
                # write raise out into the bridge run-loop as an unclean error.
                # Nobody polls after that, so what it said last is taken now.
                took = False
                while self._take_output():
                    took = True
                self._connected = False
                return took
            del self._input[:written]
        return False

    async def handle_control(self, action: str) -> list[dict[str, Any]]:
        if action == "pause":
            self._paused = True
        elif action in ("resume", "step"):
            self._paused = False
        elif action == "flow_pause":
            # Backpressure XOFF: stop reading output. Emit nothing — a snapshot
            # here would add traffic during the very congestion we're relieving.
            self._flow_paused = True
            return []
        elif action == "flow_resume":
            self._flow_paused = False
            return []
        return [self._snapshot()]

    async def get_snapshot(self) -> dict[str, Any]:
        return self._snapshot()

    async def get_analysis(self) -> str:
        return (
            f"PTYConnector command={self._command!r} "
            f"connected={self._connected} paused={self._paused} "
            f"inject={self._inject} cols={self._cols} rows={self._rows} "
            f"buffer_len={len(self._buffer)}"
        )

    async def set_mode(self, mode: str) -> list[dict[str, Any]]:
        if mode not in _VALID_MODES:
            raise ValueError(f"invalid mode {mode!r}: must be one of {sorted(_VALID_MODES)}")
        self._input_mode = mode
        return [self._hello(), self._snapshot()]

    async def clear(self) -> list[dict[str, Any]]:
        # Reset the rendered buffer only. The incremental decoder is left
        # untouched on purpose: a multibyte sequence that straddles a clear()
        # should still complete on the next poll rather than be corrupted into
        # U+FFFD by dropping its already-consumed leading bytes.
        self._buffer = ""
        return [self._snapshot()]

    def _read_master(self) -> bytes:
        data = self._read_available()
        if data or self._slave_fd is None or not self._child_has_ended():
            return data
        # The child is gone. What it wrote after the read above is still there;
        # then the terminal ends as soon as nobody has it open, the server included.
        data = self._read_available()
        if not data:
            self._close_slave()
            data = self._read_available()
        return data

    def _read_available(self) -> bytes:
        if self._master_fd is None:
            return b""
        try:
            data = os.read(self._master_fd, 4096)  # pragma: no mutate
        except BlockingIOError:
            return b""
        except OSError:
            self._connected = False
            return b""
        if not data:
            # EOF on the PTY master: nobody has the slave open any more.
            # Linux raises EIO here (handled above); macOS instead returns b"",
            # so without this branch is_connected() would never flip and the
            # session would look alive after the child is gone. The master fd is
            # non-blocking, so b"" is a true EOF — "no data yet" raises EAGAIN
            # (BlockingIOError) and is handled separately above.
            self._connected = False
        return data

    def _snapshot(self) -> dict[str, Any]:
        screen = self._buffer
        return {
            "type": "snapshot",
            "screen": screen,
            "cursor": {"row": 0, "col": 0},
            "cols": self._cols,
            "rows": self._rows,
            "screen_hash": hashlib.md5(screen.encode()).hexdigest(),  # noqa: S324  # nosec B324  # non-crypto change-detection hash
            "cursor_at_end": True,
            "has_trailing_space": False,
            "prompt_detected": None,
            "ts": time.time(),
        }

    def _hello(self) -> dict[str, Any]:
        return {"type": "worker_hello", "input_mode": self._input_mode}


_register()
