# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later

"""The local profiler runs the package's full CI workload and reports its artifacts."""

from __future__ import annotations

import importlib.util
import shlex
import subprocess
from pathlib import Path
from unittest.mock import Mock

import pytest


@pytest.mark.parametrize(("status", "complete", "expected_exit"), [(0, True, 0), (4, True, 4), (0, False, 1)])
def test_local_profiling_uses_the_package_suite(
    status: int,
    complete: bool,
    expected_exit: int,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    root = tmp_path / "my checkout"
    package = root / "packages" / "provide-uterm"
    suite = package / "tests" / "memray"
    suite.mkdir(parents=True)
    output = package / "memray-output"
    output.mkdir()
    for name in ("ansi", "event_bus"):
        (suite / f"test_{name}_stress.py").touch()
        if complete or name == "ansi":
            (output / f"{name}_stress.bin").touch()
    source = Path(__file__).resolve().parents[2] / "scripts" / "run_memray_stress.py"
    script = root / "scripts" / source.name
    script.parent.mkdir()
    script.write_bytes(source.read_bytes())
    spec = importlib.util.spec_from_file_location("local_profiler", script)
    assert spec and spec.loader
    profiler = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(profiler)
    run = Mock(return_value=subprocess.CompletedProcess([], status))
    monkeypatch.setattr(subprocess, "run", run)

    assert profiler.main() == expected_exit
    run.assert_called_once()
    command = run.call_args.args[0]
    assert command[:3] == ["uv", "run", "pytest"]
    assert command[command.index("-m") + 1] == "memray"
    assert "--no-cov" in command
    assert Path(run.call_args.kwargs["cwd"]) / command[3] == suite
    printed = capsys.readouterr().out.splitlines()
    reports = [shlex.split(line) for line in printed if line.startswith("memray ")]
    expected = [
        ["memray", action, str(output / f"{name}_stress.bin")]
        for name in ("ansi", "event_bus")
        for action in ("flamegraph", "stats")
    ]
    assert reports == (expected if expected_exit == 0 else [])
