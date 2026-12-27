#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Startup scan of login records left by ``pam_uterm``.

When uterm restarts -- an upgrade, a crash, a clean shutdown -- a live SSH login
is still alive (the SSH connection did not drop), but uterm's in-memory session
registry is gone. ``restore_capture_sessions`` re-creates sessions uterm
persisted itself; this scan covers the logins uterm never heard of -- the ones
that opened while uterm was down.

In ``mode=capture``, before notifying, ``pam_uterm`` writes the open event's
JSON line to ``<cap_dir>/uterm-cap-<pid>.login``. At startup, after
``restore_capture_sessions`` and before sessions auto-start, this module lists
those records, validates each one, and adopts the logins that pass.

The directory must belong to root or to uterm's own user, and not be writable
by everybody; its group may write, which is how producers make their files.
Each record is trusted no further than a PAM event, and less than a file uterm
wrote itself:

1. Opened in that directory without following a symlink, and judged once it is
   open, so nothing can be swapped in between: a regular file, owned by uid 0,
   not group- or world-writable, at most 16 KiB.
2. Parsed as a ``PamEvent`` with ``event: open``, ``mode: capture``; its ``pid``
   must be the one in its name, and its ``capture_socket`` exactly
   ``<dir>/uterm-cap-<pid>.sock``, which must pass confinement.
3. Its ``start_ticks`` must be present and equal what ``/proc/<pid>/stat``
   reports now. No start ticks, no adoption: a random-tag id cannot be proven.
4. Its id must not already be in the registry (a session ``persist_capture``
   restored is left as restored, with its screen, owner and recording).

A record that passes is handled as PAM's open would have been: the same
``_on_open`` path, so the session is created with decision 1's owner (the hook
is called with ``adopted: true``). A record that fails is logged once at debug
(a dead login's leftover is normal after an sshd crash) or at warning (wrong
owner, wrong shape, socket not confined) and left alone: uterm cannot remove a
root-owned file from a sticky directory, and should not.

The scan runs once, at startup. A login whose open uterm missed while running
(the notify write failed) is not covered; that is a bug to fix in the listener,
not a reason to poll.
"""

from __future__ import annotations

import os
import re
import stat
from pathlib import Path
from typing import TYPE_CHECKING

from provide.telemetry import get_logger
from provide.uterm.server.capture_record import errno_name

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.server.models import PamConfig
    from provide.uterm.server.pam_integration import OpenLogins
    from provide.uterm.server.registry import SessionRegistry

logger = get_logger(__name__)

# A login record filename: uterm-cap-<pid>.login. The pid is what pam_uterm
# wrote (the PAM process's pid), and it is also in the JSON line's "pid" field.
# The two must agree: the file's pid is the trusted one (the filename came from
# pam_uterm's _login_record_path, which used the pid it had at open time).
_LOGIN_RECORD_RE = re.compile(r"^uterm-cap-(?P<pid>\d+)\.login\Z")

# A record larger than this is not a login record: the open event JSON line is
# a few hundred bytes at most (username, tty, pid, capture_socket path,
# start_ticks, and at most a handful of ssh_auth_info keys). 16 KiB is far
# above any real record and far below a file worth reading to check.
_MAX_LOGIN_RECORD_BYTES = 16 * 1024


def _capture_dir(pam_cfg: PamConfig) -> str | None:
    """The directory to scan for login records.

    Priority: explicit ``capture_socket_dir`` > parent of ``notify_socket`` >
    None (no scan). The notify socket's parent is the fallback because
    ``pam_uterm`` defaults its ``cap_dir`` to ``/run``, the same directory the
    notify socket lives in (``/run/uterm-notify.sock``).
    """
    if pam_cfg.capture_socket_dir:
        return pam_cfg.capture_socket_dir
    if pam_cfg.notify_socket:
        return str(Path(pam_cfg.notify_socket).parent)
    return None


def _expected_capture_socket(cap_dir: str, pid: int) -> str:
    """The capture_socket path the record's pid implies."""
    return f"{cap_dir}/uterm-cap-{pid}.sock"


class _RefusedError(Exception):
    """Why something on disk is not trusted, in the words of the log."""


def _open_directory(path: str) -> int:
    """The capture directory, open; :class:`_RefusedError` for one others control."""
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    info = os.fstat(fd)
    if info.st_uid not in (0, os.geteuid()):
        problem = f"wrong_owner uid={info.st_uid}"
    elif info.st_mode & stat.S_IWOTH:
        problem = f"writable mode={stat.S_IMODE(info.st_mode):o}"
    else:
        return fd
    os.close(fd)
    raise _RefusedError(problem)


def _read_record(directory: int, name: str) -> bytes:
    """The bytes of the record *name*; :class:`_RefusedError` for one root did not write.

    A capture-group member can create files in the directory but cannot create
    one owned by root, so a forged record needs root. A FIFO is not waited for.
    """
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            raise _RefusedError("not_regular_file")
        if info.st_uid != 0:
            raise _RefusedError(f"wrong_owner uid={info.st_uid}")
        if info.st_mode & 0o022:  # group- or world-writable
            raise _RefusedError(f"writable mode={stat.S_IMODE(info.st_mode):o}")
        with os.fdopen(fd, "rb", closefd=False) as handle:
            # One byte past the limit is enough to know, whatever size was promised.
            data = handle.read(_MAX_LOGIN_RECORD_BYTES + 1)
    finally:
        os.close(fd)
    if len(data) > _MAX_LOGIN_RECORD_BYTES:
        raise _RefusedError("too_large")
    return data


def _read_records(cap_dir: str) -> tuple[list[tuple[Path, int, bytes]], int]:
    """The records in *cap_dir* that root wrote, with their pids, and how many others there are."""
    records: list[tuple[Path, int, bytes]] = []
    skipped = 0
    try:
        directory = _open_directory(cap_dir)
    except FileNotFoundError:
        # No logins have opened, or capture_socket_dir was never created.
        return records, skipped
    except (OSError, _RefusedError) as exc:
        logger.warning("pam_capture_adopt_skipped dir=%s reason=%s", cap_dir, _reason(exc))
        return records, skipped
    try:
        # The open directory, not its path again: pathlib cannot list one.
        for name in sorted(os.listdir(directory)):  # noqa: PTH208
            match = _LOGIN_RECORD_RE.match(name)
            if match is None:
                continue  # not a login record
            path = Path(cap_dir) / name
            try:
                records.append((path, int(match.group("pid")), _read_record(directory, name)))
            except FileNotFoundError:
                skipped += 1  # the login has just ended
            except (OSError, _RefusedError) as exc:
                logger.warning("pam_capture_adopt_skipped path=%s reason=%s", path, _reason(exc))
                skipped += 1
    finally:
        os.close(directory)
    return records, skipped


def _reason(exc: OSError | _RefusedError) -> str:
    return f"read_failed error={errno_name(exc)}" if isinstance(exc, OSError) else str(exc)


async def scan_login_records(
    pam_cfg: PamConfig,
    registry: SessionRegistry,
    logins: OpenLogins | None = None,
    *,
    on_metric: Callable[[str, int], None] | None = None,
    egress_proxy_url: str | None = None,
) -> tuple[int, int]:
    """Scan login records at startup and adopt logins uterm never heard of.

    Runs after ``restore_capture_sessions`` and before sessions auto-start, only
    when ``pam.mode = "capture"``. Each record that passes the four checks (see
    the module docstring) is handled as PAM's open would have been, via
    ``_on_open`` with ``adopted=True``.

    Returns ``(adopted, skipped)`` -- the count of sessions adopted and the
    count of records that failed a check. A record whose login has ended is
    "skipped" at debug (normal after an sshd crash); a record with the wrong
    owner, shape, or socket is "skipped" at warning.
    """
    if pam_cfg.mode != "capture":
        return (0, 0)

    cap_dir = _capture_dir(pam_cfg)
    if cap_dir is None:
        return (0, 0)

    cap_path = Path(cap_dir)
    records, skipped = _read_records(cap_dir)
    adopted = 0

    # Lazy import: the pam_integration layer is optional in some deployments
    # (it pulls in provide-uterm-platform for PamEvent). The scan is only
    # meaningful when PAM capture mode is configured, which implies the layer
    # is installed.
    from provide.uterm.pty.pam_listener import _parse_event
    from provide.uterm.server.pam_integration import (
        OpenLogins,
        _login_key,
        _on_open,
        _process_start_ticks,
        _remember_login,
        _session_id,
    )

    logins = OpenLogins() if logins is None else logins

    for entry, pid, data in records:
        ev = _parse_event(data)
        if ev is None:
            logger.warning("pam_capture_adopt_skipped path=%s reason=bad_json", entry)
            skipped += 1
            continue

        if ev.event != "open" or ev.mode != "capture":
            logger.warning(
                "pam_capture_adopt_skipped path=%s reason=wrong_event event=%s mode=%s",
                entry,
                ev.event,
                ev.mode,
            )
            skipped += 1
            continue

        if ev.pid != pid:
            logger.warning("pam_capture_adopt_skipped path=%s reason=pid_mismatch got=%d", entry, ev.pid)
            skipped += 1
            continue

        # The capture_socket must be exactly <dir>/uterm-cap-<pid>.sock for the
        # pid in its filename, and must be confined to the capture directory.
        expected_socket = _expected_capture_socket(cap_dir, pid)
        if ev.capture_socket != expected_socket:
            logger.warning(
                "pam_capture_adopt_skipped path=%s reason=socket_mismatch expected=%s got=%s",
                entry,
                expected_socket,
                ev.capture_socket,
            )
            skipped += 1
            continue

        # Confinement: the socket path must be inside the capture directory.
        try:
            resolved_socket = Path(ev.capture_socket).resolve()
            resolved_dir = cap_path.resolve()
            if not resolved_socket.is_relative_to(resolved_dir):
                logger.warning(
                    "pam_capture_adopt_skipped path=%s reason=socket_not_confined socket=%s",
                    entry,
                    ev.capture_socket,
                )
                skipped += 1
                continue
        except Exception:
            logger.warning(
                "pam_capture_adopt_skipped path=%s reason=socket_resolve_failed socket=%s",
                entry,
                ev.capture_socket,
            )
            skipped += 1
            continue

        # ── Step 3: start_ticks must match /proc/<pid>/stat now ─────────────
        # No start ticks, no adoption: a random-tag id cannot be proven. The
        # event's start_ticks is what pam_uterm wrote at login time; the current
        # /proc/<pid>/stat start_ticks is what the process reports now. They
        # must be equal — a pid reused by a different process is gone.
        if ev.start_ticks is None:
            logger.debug("pam_capture_adopt_skipped path=%s reason=no_start_ticks", entry)
            skipped += 1
            continue

        current_ticks = _process_start_ticks(pid)
        if current_ticks is None or current_ticks != ev.start_ticks:
            # A dead login's leftover is normal after an sshd crash; debug, not
            # warning.
            logger.debug(
                "pam_capture_adopt_skipped path=%s reason=login_dead pid=%d",
                entry,
                pid,
            )
            skipped += 1
            continue

        # ── Step 4: id not already in the registry ─────────────────────────
        # A session persist_capture restored is left as restored. Build the id
        # the same way _on_open does (it reads /proc, which we just verified).
        session_id = _session_id(ev)
        existing = await registry.get_definition(session_id)
        if existing is not None:
            # Restored from its file; its close is still to come.
            _remember_login(logins, _login_key(ev), session_id)
            logger.debug(
                "pam_capture_adopt_skipped path=%s reason=already_in_registry session_id=%s",
                entry,
                session_id,
            )
            skipped += 1
            continue

        # ── Adopted: the same _on_open path, with adopted=True ──────────────
        try:
            made = await _on_open(
                ev,
                pam_cfg,
                registry,
                logins.bridges,
                logins,
                on_metric=on_metric,
                adopted=True,
                egress_proxy_url=egress_proxy_url,
            )
        except Exception as exc:
            logger.warning(
                "pam_capture_adopt_failed session_id=%s pid=%d error=%s",
                session_id,
                pid,
                exc,
            )
            made = False
        # Without a session (the registry refused it, or its socket is bound
        # already) the login is not adopted, and the log says why by now. The
        # record is left in place; a restart tries it again.
        if made:
            adopted += 1
            logger.info("pam_capture_adopted session_id=%s pid=%d", session_id, pid)
        else:
            skipped += 1

    if adopted or skipped:
        logger.info(
            "pam_capture_adopt_scan_complete adopted=%d skipped=%d dir=%s",
            adopted,
            skipped,
            cap_dir,
        )

    return (adopted, skipped)
