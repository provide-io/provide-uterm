#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A signal that ends a manager ends its workers as well. Everything here is a real process."""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
from typing import TYPE_CHECKING

import pytest

from provide.uterm.manager.process_impl_spawn import _somebody_lives

if TYPE_CHECKING:
    from pathlib import Path

# A manager with two workers. It says so once both run.
PROGRAM = """
import asyncio, sys
from types import SimpleNamespace
from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig

here = sys.argv[1]
config = ManagerConfig(
    port=0, state_file=f"{here}/state.json", log_dir=here, timeseries_dir=here, log_level="critical"
)
worker = SimpleNamespace(worker_module="idle_worker", configure_worker_env=lambda *_args, **_more: None)
_app, manager = create_manager_app(config, worker_registry={"default": worker})

async def main():
    serving = asyncio.create_task(manager.run())
    while manager._server is None or not manager._server.started:
        await asyncio.sleep(0.01)
    manager.set_desired(2)
    for name in ("a", "b"):
        await manager.spawn_agent(f"{here}/agent.yaml", name)
    print("up", *(process.pid for process in manager.processes.values()), file=sys.stderr, flush=True)
    await serving

asyncio.run(main())
"""


@pytest.mark.skipif(os.name == "nt", reason="Windows has no such signals")
@pytest.mark.usefixtures("real_groups")
@pytest.mark.parametrize("asked", [signal.SIGTERM, signal.SIGINT])
def test_a_signal_ends_the_workers_as_well(tmp_path: Path, asked: signal.Signals) -> None:
    (tmp_path / "idle_worker.py").write_text("import time\ntime.sleep(60)\n")
    (tmp_path / "agent.yaml").write_text("worker_type: default\n")
    log = tmp_path / "log"
    with log.open("w") as stderr:
        program = subprocess.Popen(
            [sys.executable, "-c", PROGRAM, str(tmp_path)],
            stderr=stderr,
            env={**os.environ, "PYTHONPATH": str(tmp_path)},
        )
    try:
        workers: list[int] = []
        while not workers and program.poll() is None:
            workers = [
                int(pid) for line in log.read_text().splitlines() if line[:3] == "up " for pid in line[3:].split()
            ]
        assert len(workers) == 2, log.read_text()
        program.send_signal(asked)
        program.wait(30)
        assert not any(_somebody_lives(pid) for pid in workers)
    finally:
        program.kill()
        program.wait()
        for pid in workers:
            if _somebody_lives(pid):
                os.killpg(pid, signal.SIGKILL)
    saved = json.loads((tmp_path / "state.json").read_text())
    assert (saved["desired_agents"], sorted(saved["agents"])) == (2, ["a", "b"])
