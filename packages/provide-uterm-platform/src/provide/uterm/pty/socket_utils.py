#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Shared socket helpers for the PTY transport layer."""

from __future__ import annotations

import os
import socket


def validate_socket_path(path: str) -> None:
    """Reject Unix socket paths that aren't absolute or contain null bytes."""
    if "\x00" in path:
        raise ValueError("socket path contains null byte")
    if not path.startswith("/"):
        raise ValueError("socket path must be an absolute path")


def bind_with_mode(path: str, mode: int) -> socket.socket:
    """A Unix socket bound at *path* for those that *mode* lets in. It does not listen yet.

    Until it does it refuses every connection, so nobody gets in before the
    mode is set. A umask would set it with the bind, but is the whole
    process's: what other threads created meanwhile would get it too.
    """
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        sock.bind(path)
        os.chmod(path, mode)  # noqa: PTH101
    except BaseException:
        sock.close()
        raise
    return sock


__all__ = ["bind_with_mode", "validate_socket_path"]
