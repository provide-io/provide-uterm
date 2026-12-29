#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Focused survivor tests for ``provide.uterm.manager.process_impl``."""

from __future__ import annotations

import asyncio
import os
import signal
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock, patch

import pytest

from provide.uterm.manager import process_impl, process_impl_spawn
from provide.uterm.manager.process import AgentProcessManager


def test_signal_posix_process_group_signals_the_group_the_process_leads() -> None:
    with patch.object(process_impl.os, "killpg") as killpg:
        AgentProcessManager._signal_posix_process_group(1234, signal.SIGTERM)

    killpg.assert_called_once_with(1234, signal.SIGTERM)


def test_try_set_subreaper_calls_prctl_with_exact_arguments(monkeypatch: pytest.MonkeyPatch) -> None:
    cdll_calls: list[tuple[str, bool]] = []
    prctl_calls: list[tuple[object, ...]] = []

    class FakeLibc:
        def prctl(self, *args: object) -> int:
            prctl_calls.append(args)
            return 0

    def fake_cdll(name: str, *, use_errno: bool = False) -> FakeLibc:
        cdll_calls.append((name, use_errno))
        return FakeLibc()

    monkeypatch.setattr(process_impl.sys, "platform", "linux")
    monkeypatch.setitem(sys.modules, "ctypes", SimpleNamespace(CDLL=fake_cdll))

    fake_logger = MagicMock()
    monkeypatch.setattr(process_impl, "logger", fake_logger)
    AgentProcessManager._try_set_subreaper()

    assert cdll_calls == [("libc.so.6", True)]
    assert prctl_calls == [(36, 1, 0, 0, 0)]
    fake_logger.debug.assert_called_once_with("subreaper_set")


async def test_wait_for_process_exit_awaits_coroutine_wait_with_timeout() -> None:
    calls: list[str] = []

    class AsyncWaitProcess:
        async def wait(self) -> None:
            calls.append("waited")

    await AgentProcessManager._wait_for_process_exit(AsyncWaitProcess(), 0.5)  # type: ignore[arg-type]

    assert calls == ["waited"]


async def test_wait_for_process_exit_coroutine_wait_uses_direct_coroutine_branch() -> None:
    class AsyncWaitProcess:
        async def wait(self) -> None:
            return None

    with patch.object(process_impl.asyncio, "get_running_loop") as get_running_loop:
        await AgentProcessManager._wait_for_process_exit(AsyncWaitProcess(), 0.5)  # type: ignore[arg-type]

    get_running_loop.assert_not_called()


async def test_wait_for_process_exit_coroutine_wait_passes_timeout() -> None:
    class AsyncWaitProcess:
        async def wait(self) -> None:
            return None

    real_wait_for = asyncio.wait_for
    timeouts: list[float | None] = []

    async def wait_for_spy(awaitable: object, *, timeout: float | None = None) -> object:
        timeouts.append(timeout)
        return await real_wait_for(awaitable, timeout=timeout)  # type: ignore[arg-type]

    with patch.object(process_impl.asyncio, "wait_for", side_effect=wait_for_spy):
        await AgentProcessManager._wait_for_process_exit(AsyncWaitProcess(), 0.5)  # type: ignore[arg-type]

    assert timeouts == [0.5]


async def test_wait_for_process_exit_awaits_awaitable_result_from_sync_wait() -> None:
    calls: list[str] = []

    async def inner_wait() -> None:
        calls.append("awaited")

    class AwaitableReturningProcess:
        def wait(self) -> object:
            return inner_wait()

    await AgentProcessManager._wait_for_process_exit(AwaitableReturningProcess(), 0.5)  # type: ignore[arg-type]

    assert calls == ["awaited"]


async def test_wait_for_process_exit_applies_timeout_to_awaitable_result() -> None:
    class AwaitableSentinel:
        def __await__(self) -> object:
            if False:
                yield None
            return None

    class AwaitableReturningProcess:
        def wait(self) -> object:
            return AwaitableSentinel()

    real_wait_for = asyncio.wait_for
    timeouts: list[float | None] = []

    async def wait_for_spy(awaitable: object, *, timeout: float | None = None) -> object:
        timeouts.append(timeout)
        if isinstance(awaitable, asyncio.Future):
            return await real_wait_for(awaitable, timeout=timeout)
        return None

    with patch.object(process_impl.asyncio, "wait_for", side_effect=wait_for_spy):
        await AgentProcessManager._wait_for_process_exit(AwaitableReturningProcess(), 0.5)  # type: ignore[arg-type]

    assert timeouts == [0.5, 0.5]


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
    assert process_impl_spawn._lives_in(stat, 7) == lives


def test_a_process_that_ended_meanwhile_does_not_live(tmp_path: Path) -> None:
    assert not process_impl_spawn._lives_in(tmp_path / "stat", 7)


@pytest.mark.usefixtures("real_groups")
@pytest.mark.parametrize(("members", "lives"), [([], False), ([False], False), ([False, True], True)])
def test_linux_asks_the_process_table(monkeypatch: pytest.MonkeyPatch, members: list[bool], lives: bool) -> None:
    asked: list[tuple[str, ...]] = []

    class _Proc:
        def __init__(self, path: str) -> None:
            asked.append((path,))

        def glob(self, pattern: str) -> list[bool]:
            asked.append((pattern,))
            return members

    monkeypatch.setattr(sys, "platform", "linux")
    killpg = MagicMock()
    monkeypatch.setattr(os, "killpg", killpg)
    monkeypatch.setattr(process_impl_spawn, "Path", _Proc)
    monkeypatch.setattr(process_impl_spawn, "_lives_in", lambda member, group: member and group == 7)
    assert process_impl_spawn._somebody_lives(7) is lives
    killpg.assert_called_once_with(7, 0)
    assert asked == [("/proc",), ("[0-9]*/stat",)]


@pytest.mark.usefixtures("real_groups")
def test_elsewhere_whoever_can_be_signalled_lives(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(sys, "platform", "darwin")
    monkeypatch.setattr(process_impl_spawn, "Path", MagicMock(side_effect=AssertionError))
    monkeypatch.setattr(os, "killpg", MagicMock())
    assert process_impl_spawn._somebody_lives(7) is True
    monkeypatch.setattr(os, "killpg", MagicMock(side_effect=ProcessLookupError))
    assert process_impl_spawn._somebody_lives(7) is False


@pytest.mark.usefixtures("real_groups")
def test_windows_has_no_groups() -> None:
    with patch.object(os, "name", "nt"), patch.object(os, "killpg") as killpg:
        lives = process_impl_spawn._somebody_lives(7)
    assert lives is False
    killpg.assert_not_called()


class _Group:
    """A process group on a clock of its own, that lives until told otherwise."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch, *, ends_at: float = float("inf"), kills: int = 10**6) -> None:
        self.now, self.ends_at, self.kills = 100.0, 100.0 + ends_at, kills
        self.asked = 0
        self.signals: list[tuple[float, int]] = []
        monkeypatch.setattr(process_impl_spawn, "_STRAGGLER_GRACE_S", 0.5)
        monkeypatch.setattr(process_impl_spawn, "_KILLED_GRACE_S", 1.0)
        monkeypatch.setattr(process_impl_spawn, "_GROUP_POLL_S", 0.25)
        monkeypatch.setattr(process_impl_spawn, "_somebody_lives", self.somebody_lives)
        monkeypatch.setattr(process_impl_spawn, "time", SimpleNamespace(monotonic=lambda: self.now))
        monkeypatch.setattr(process_impl_spawn, "asyncio", SimpleNamespace(sleep=self.sleep))

    def somebody_lives(self, leader: int) -> bool:
        assert leader == 7
        self.asked += 1
        assert self.asked < 100, "whoever waits for the group never stops"
        return self.now < self.ends_at and self.kills > 0

    async def sleep(self, delay: float) -> None:
        self.now += delay

    async def stop(self, *, exits: bool = True, refuses: type[Exception] | None = None) -> None:
        manager = AgentProcessManager(MagicMock())

        def signal_group(pid: int, sig: int) -> None:
            assert pid == 7
            self.signals.append((self.now - 100, sig))
            self.kills -= sig == signal.SIGKILL
            if refuses is not None:
                raise refuses

        async def wait(_process: Any, _timeout_s: float) -> None:
            if not exits:
                raise TimeoutError

        with (
            patch.object(manager, "_signal_posix_process_group", signal_group),
            patch.object(manager, "_wait_for_process_exit", wait),
        ):
            await manager._stop_process_tree(agent_id="a", process=MagicMock(pid=7))


TERM, KILL = signal.SIGTERM, signal.SIGKILL
posix_only = pytest.mark.skipif(os.name == "nt", reason="Windows has no process groups")


@posix_only
@pytest.mark.parametrize("refuses", [None, ProcessLookupError, PermissionError])
@pytest.mark.parametrize(
    ("group", "exits", "signals"),
    [
        ({"ends_at": 0}, True, [(0, TERM)]),
        ({"ends_at": 0.25}, True, [(0, TERM)]),
        # Not in time, and one signal does not reach all of them.
        ({"kills": 2}, True, [(0, TERM), (0.5, KILL), (0.75, KILL)]),
        ({}, True, [(0, TERM), (0.5, KILL), (0.75, KILL), (1.0, KILL), (1.25, KILL)]),
        ({"kills": 1}, False, [(0, TERM), (0, KILL)]),
        ({"kills": 2}, False, [(0, TERM), (0, KILL), (0, KILL)]),
    ],
)
async def test_a_group_is_killed_until_nobody_is_left(
    monkeypatch: pytest.MonkeyPatch,
    refuses: type[Exception] | None,
    group: dict[str, Any],
    exits: bool,
    signals: list[tuple[float, int]],
) -> None:
    world = _Group(monkeypatch, **group)
    await world.stop(exits=exits, refuses=refuses)
    assert world.signals == signals


async def test_a_group_is_watched_until_it_ends_or_the_time_is_up(monkeypatch: pytest.MonkeyPatch) -> None:
    world = _Group(monkeypatch, ends_at=0.5)
    await process_impl_spawn._group_ends(7, 5.0)
    assert world.now == 100.5
    world.ends_at = float("inf")
    await process_impl_spawn._group_ends(7, 0.75)
    assert world.now == 101.25
