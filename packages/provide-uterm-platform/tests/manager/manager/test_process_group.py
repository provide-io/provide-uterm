#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Nobody of a stopped worker's process group gets away."""

from __future__ import annotations

import os
import signal
import subprocess
import time
from unittest.mock import MagicMock

import pytest

from provide.uterm.manager.process import AgentProcessManager
from provide.uterm.manager.process_impl_spawn import _somebody_lives

pytestmark = [
    pytest.mark.skipif(os.name == "nt", reason="Windows has no process groups"),
    pytest.mark.usefixtures("real_groups"),
]

# Its processes do little else than start the next one and exit, so that one
# signal rarely reaches all. It says "up" once it does.
FORKING = "trap '' HUP; f() { f & }; " + "f; " * 16 + "echo up; exec sleep 60"
# The first ends when asked to; the second does not.
STUBBORN = "(trap '' TERM; echo up; sleep 60; sleep 60) & exec sleep 60"


def _worker(script: str) -> subprocess.Popen[bytes]:
    process = subprocess.Popen(["/bin/sh", "-c", script], start_new_session=True, stdout=subprocess.PIPE)
    assert process.stdout is not None
    with process.stdout:
        assert process.stdout.readline() == b"up\n"
    return process


def _is_left(leader: int) -> bool:
    """Whether anybody is, and sees to it if so."""
    is_left = _somebody_lives(leader)
    deadline = time.monotonic() + 10
    while _somebody_lives(leader) and time.monotonic() < deadline:
        os.killpg(leader, signal.SIGKILL)
        time.sleep(0.02)
    return is_left


@pytest.mark.parametrize("script", [FORKING] * 5 + [STUBBORN])
async def test_the_whole_group_is_stopped(script: str) -> None:
    process = _worker(script)
    await AgentProcessManager(MagicMock())._stop_process_tree(agent_id="a", process=process)
    assert not _is_left(process.pid)


async def test_the_dead_nobody_has_reaped_do_not_count() -> None:
    process = subprocess.Popen(["/usr/bin/true"], start_new_session=True)
    # Waits for it to end, and leaves it unreaped.
    os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOWAIT)
    assert not _somebody_lives(process.pid)
    process.wait()
    assert not _somebody_lives(process.pid)
