#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Nobody of a stopped worker's process group gets away."""

from __future__ import annotations

import os
import signal
import subprocess
import sys
import time
from pathlib import Path
from unittest.mock import MagicMock, patch

import pytest

from provide.uterm.manager.process import AgentProcessManager
from provide.uterm.manager.process_impl_spawn import _lives_in, _somebody_lives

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


@pytest.mark.parametrize(
    ("line", "lives"),
    [
        ("7 (sh) S 1 7 7 0", True),
        ("8 (sh) R 7 7 7 0", True),
        ("8 (a ) Z 1 9 (b) D 7 7 7 0", True),
        ("8 (\xff) S 7 7 7 0", True),
        ("8 (sh) Z 1 7 7 0", False),
        ("8 (sh) X 1 7 7 0", False),
        ("8 (sh) x 1 7 7 0", False),
        ("8 (sh) S 7 8 8 0", False),
        ("8 (sh) S 7", False),
        ("", False),
    ],
)
def test_a_line_of_the_process_table_tells_who_lives_in_a_group(tmp_path: Path, line: str, lives: bool) -> None:
    stat = tmp_path / "stat"
    stat.write_text(line, encoding="latin-1")
    assert _lives_in(stat, 7) == lives


def test_a_process_that_ended_meanwhile_does_not_live(tmp_path: Path) -> None:
    assert not _lives_in(tmp_path / "stat", 7)


@pytest.mark.parametrize(("members", "lives"), [([], False), (["Z"], False), (["Z", "S"], True)])
def test_linux_asks_the_process_table(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, members: list[str], lives: bool
) -> None:
    for number, state in enumerate(members):
        directory = tmp_path / str(number)
        directory.mkdir()
        (directory / "stat").write_text(f"{number} (sh) {state} 1 7 7 0")
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(os, "killpg", MagicMock())
    monkeypatch.setattr("provide.uterm.manager.process_impl_spawn.Path", lambda _proc: tmp_path)
    assert _somebody_lives(7) == lives


def test_windows_has_no_groups() -> None:
    with patch.object(os, "name", "nt"), patch.object(os, "killpg") as killpg:
        lives = _somebody_lives(7)
    assert not lives
    killpg.assert_not_called()
