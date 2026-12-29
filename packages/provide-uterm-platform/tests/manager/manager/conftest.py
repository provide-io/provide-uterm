#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Shared fixtures for the manager test suite.

The autouse ``_mutation_blanket_process_mock`` fixture exists ONLY for the mutmut
mutation gate on ``manager/process_impl.py``. A mutant that defeats one of
``spawn_agent``'s early guards (``max_agents`` / ``Path.exists`` / policy gate)
falls through to the real ``asyncio.to_thread(self._spawn_process, ...)`` ->
``subprocess.Popen``; likewise a ``_stop_process_tree`` mutant can reach the real
``os.killpg``. In a mutmut-forked worker that real child leaks into
mutmut's ``os.wait()`` reaper (KeyError -> whole-run crash) and a mutated PID could
signal an unrelated process group. The per-test mocks in the individual suites do
NOT cover guard-defeat mutants, so we blanket-mock the OS spawn/kill primitives for
the whole module — but ONLY during a mutation run, keyed on ``MUTANT_UNDER_TEST``
(mutmut sets it for every phase: 'stats'/'fail'/mutant-name; it is ABSENT under
normal pytest, so real-spawn tests like ``test_process.py`` are untouched).
"""

from __future__ import annotations

import asyncio
import itertools
import os
import subprocess
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, MagicMock

import httpx2
import pytest
from starlette.testclient import TestClient

from provide.uterm.manager import process_impl_spawn
from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig

if TYPE_CHECKING:
    from collections.abc import Callable
    from pathlib import Path

    from fastapi import FastAPI

    from provide.uterm.manager.core import AgentManager
    from provide.uterm.manager.process import AgentProcessManager


@dataclass
class Fleet:
    """A manager whose workers are no real processes, and somebody who asks it."""

    app: FastAPI
    manager: AgentManager
    pm: AgentProcessManager
    directory: Path
    #: What was started, from what: ``(agent_id, config)``.
    started: list[tuple[str, str]] = field(default_factory=list)

    def config(self, name: str = "agent.yaml") -> str:
        """The path of a configuration that may be started from."""
        path = self.directory / "configs" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text("worker_type: default\n")
        return str(path)

    async def ask(self, method: str, path: str, **more: Any) -> httpx2.Response:
        """Ask as a program on this machine does."""
        transport = httpx2.ASGITransport(app=self.app)
        async with httpx2.AsyncClient(transport=transport, base_url="http://localhost") as client:
            return await client.request(method, path, **more)

    def states(self) -> dict[str, str]:
        """How each agent is."""
        return {agent_id: agent.state for agent_id, agent in self.manager.agents.items()}


@pytest.fixture
def next_group(monkeypatch: pytest.MonkeyPatch) -> asyncio.Event:
    """What a batch waits for that is to pause for a minute between two groups."""
    go_on, sleep = asyncio.Event(), asyncio.sleep

    async def pause(delay: float, *args: Any) -> None:
        await (go_on.wait() if delay == 60 else sleep(delay, *args))

    monkeypatch.setattr(asyncio, "sleep", pause)
    return go_on


@pytest.fixture
def fleet_of(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Callable[..., Fleet]:
    """Make a manager by the settings given, with one kind of worker."""

    def make(**settings: Any) -> Fleet:
        kept = {
            "state_file": str(tmp_path / "state.json"),
            "log_dir": str(tmp_path / "logs"),
            "timeseries_dir": str(tmp_path / "metrics"),
            "spawn_config_dir": str(tmp_path.resolve() / "configs"),
        }
        worker = MagicMock(worker_module="a.worker")
        app, manager = create_manager_app(ManagerConfig(**{**kept, **settings}), worker_registry={"default": worker})
        pm = manager.agent_process_manager
        fleet = Fleet(app, manager, pm, tmp_path.resolve())
        pids = itertools.count(1_000_001)  # past the highest there is

        def spawn(agent_id: str, cmd: list[str], _env: dict[str, str]) -> MagicMock:
            fleet.started.append((agent_id, cmd[cmd.index("--config") + 1]))
            process = MagicMock(pid=next(pids), returncode=None)
            process.poll.side_effect = lambda: process.returncode
            return process

        async def stop(*, agent_id: str, process: Any, timeout_s: float = 0) -> None:
            if process is not None:
                process.returncode = -15

        monkeypatch.setattr(pm, "_spawn_process", spawn)
        monkeypatch.setattr(pm, "_stop_process_tree", stop)
        return fleet

    return make


@pytest.fixture(autouse=True)
def _asked_from_this_machine(monkeypatch: pytest.MonkeyPatch) -> None:
    # Without a token the manager answers to the names of this machine only, and
    # the test client's own is another.
    init, connect = TestClient.__init__, TestClient.websocket_connect

    def here(self: TestClient, app: Any, base_url: str = "http://localhost", **more: Any) -> None:
        init(self, app, base_url, **more)

    monkeypatch.setattr(TestClient, "__init__", here)
    monkeypatch.setattr(TestClient, "websocket_connect", lambda self, url: connect(self, f"ws://localhost{url}"))


@pytest.fixture
def real_groups() -> None:
    """Ask for this where the process stopped is a real one."""


@pytest.fixture(autouse=True)
def _groups_of_made_up_processes_are_empty(request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch) -> None:
    # A mocked process has a pid that may well be that of a real group here.
    if "real_groups" not in request.fixturenames:
        monkeypatch.setattr(process_impl_spawn, "_somebody_lives", lambda _leader: False)
        # Nobody waits for these, and a mutant that does is found out at once.
        monkeypatch.setattr(process_impl_spawn, "_KILLED_GRACE_S", 0.05)


@pytest.fixture(autouse=True)
def _mutation_blanket_process_mock(monkeypatch: pytest.MonkeyPatch) -> None:
    if not os.environ.get("MUTANT_UNDER_TEST"):
        return

    def _fake_popen(*_args: object, **_kwargs: object) -> MagicMock:
        proc = MagicMock()
        proc.pid = 4242
        proc.wait.return_value = 0
        proc.poll.return_value = None
        return proc

    monkeypatch.setattr(subprocess, "Popen", _fake_popen)
    monkeypatch.setattr(os, "killpg", MagicMock(), raising=False)
    fake_async_proc = MagicMock()
    fake_async_proc.wait = AsyncMock(return_value=0)
    monkeypatch.setattr(
        asyncio,
        "create_subprocess_exec",
        AsyncMock(return_value=fake_async_proc),
        raising=False,
    )
    # Replace process_impl's asyncio.sleep with a zero-DELAY sleep that STILL YIELDS
    # (``await real_sleep(0)``) for EVERY manager test during a mutation run. Two
    # timeout-class hazards this removes: (1) spawn_swarm's inter-group
    # ``asyncio.sleep(group_delay)`` — unreached by the original in single-group tests
    # but reached by group-math mutants, which would sleep the real (often 60s) delay
    # -> mutmut ``timeout``; (2) monitor_processes' loop runs with health_check_interval
    # 0, i.e. a ``sleep(0)`` busy-spin that its covering tests drive for a REAL 0.05s
    # window (``create_task`` + ``await asyncio.sleep(0.05)`` + ``cancel``) — cheap
    # locally but CPU-starved/slow on a loaded CI runner, so a borderline mutant flaked
    # to ``timeout`` there (passed locally). The zero-delay-but-yielding sleep makes the
    # monitor loop run a single deterministic iteration (its ``_handle_*`` mocks still
    # fire once) and the test return immediately, killing the flakiness. It is NOT a
    # no-op mock (that would break tests that sleep to yield, e.g. start_spawn_swarm).
    # ``min(delay, 0)`` clamps the real (positive) delay to 0 — instant — WHILE keeping
    # asyncio.sleep's real type semantics: a sleep-arg mutant like ``sleep(None)`` still
    # raises TypeError (min(None, 0) raises), so it stays killable rather than masked.
    _real_sleep = asyncio.sleep

    async def _zero_delay_sleep(_delay: float = 0, *args: object, **kwargs: object) -> None:
        await _real_sleep(min(_delay, 0))

    monkeypatch.setattr("provide.uterm.manager.process_impl.asyncio.sleep", _zero_delay_sleep)
