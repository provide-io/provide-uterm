#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Starts ``pywrangler dev``, and stops all of it.

It is a chain of programs (pywrangler, npx, wrangler, workerd, esbuild), and a
signal to the first does not reach the others: they lived on after each run.
So the chain gets a process group of its own, and the group gets the signal.
"""

from __future__ import annotations

import os
import signal
import subprocess
import time
from typing import Any

STOP_TIMEOUT_S = 10.0
_POLL_S = 0.05


def start(command: list[str], **options: Any) -> subprocess.Popen[Any]:
    """Start *command* as the leader of a process group."""
    return subprocess.Popen(command, start_new_session=True, **options)


def stop(process: subprocess.Popen[Any], timeout_s: float = STOP_TIMEOUT_S) -> None:
    """Ask the group to end, and kill who is left after *timeout_s*."""
    for sig in (signal.SIGTERM, signal.SIGKILL):
        deadline = time.monotonic() + timeout_s
        is_left = _signal(process.pid, sig)
        while is_left and time.monotonic() < deadline:
            time.sleep(_POLL_S)
            process.poll()  # reaped, or the group would not empty
            # The child of one that was forking just then missed the signal.
            is_left = _signal(process.pid, sig if sig == signal.SIGKILL else 0)
        if not is_left:
            break
    process.wait(timeout=timeout_s)


def _signal(group: int, sig: int) -> bool:
    """Whether anybody was there to get it. macOS refuses when all are dead."""
    try:
        os.killpg(group, sig)
    except (ProcessLookupError, PermissionError):
        return False
    return True
