#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Crash recovery shared by the five Unix workers."""

from __future__ import annotations

import errno
import os
import re
import secrets
import socket
import stat
from contextlib import suppress
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from pathlib import Path


def owner_path(path: Path) -> Path:
    """A hard link pins the socket inode. Never reuse an old claim name."""
    return path.with_name(f"{path.name}.uterm-v1-{os.getpid()}-{secrets.token_hex(16)}")


def remove_same(path: Path, original: os.stat_result) -> None:
    """A replacement belongs to someone else."""
    with suppress(FileNotFoundError):
        if os.path.samestat(original, path.lstat()):
            path.unlink()


def recover(path: Path) -> None:
    """Only claim a marked socket with a dead owner and a refused connection."""
    try:
        original = path.lstat()
    except FileNotFoundError:
        return
    if (
        not stat.S_ISSOCK(original.st_mode)
        or stat.S_IMODE(original.st_mode) != 0o600
        or original.st_uid != os.geteuid()
    ):
        return
    prefix = path.name + ".uterm-v1-"
    with os.scandir(path.parent) as entries:
        for entry in entries:
            marker = path.parent / entry.name
            suffix = marker.name.removeprefix(prefix)
            match = re.fullmatch(r"([1-9][0-9]{0,9})-[a-f0-9]{32}", suffix)
            if suffix == marker.name or not match or not os.path.samestat(original, marker.lstat()):
                continue
            pid = int(match[1])
            if pid > 2**31 - 1:
                continue
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                pass
            else:
                return
            with socket.socket(socket.AF_UNIX) as probe:
                probe.setblocking(False)
                if probe.connect_ex(os.fspath(path)) != errno.ECONNREFUSED:
                    return
            # Only one contender can move this exact generation. Its new name
            # identifies a live claimant, even if another worker starts midway.
            claim = owner_path(path)
            marker.rename(claim)
            if os.path.samestat(original, claim.lstat()):
                remove_same(path.with_name(path.name + ".u"), original)
                remove_same(path, original)
                remove_same(claim, original)
            return
