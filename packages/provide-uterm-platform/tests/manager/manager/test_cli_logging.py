#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise the standalone logging pipeline in fresh interpreters."""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

_SPEC = json.loads((Path(__file__).resolve().parents[5] / "spec/manager_log_levels.json").read_text())
# Let the manager construct the real Uvicorn configuration, then end before
# accepting requests. Each child owns its logging handlers and working files.
_PROGRAM = """
import asyncio
import sys
import uvicorn

async def observe(server):
    print("uvicorn-level", server.config.log_level)

uvicorn.Server.serve = observe
if sys.argv[1:] == ["embedded"]:
    from provide.telemetry import TelemetryConfig
    from provide.telemetry.logger.core import configure_logging
    cfg = TelemetryConfig.from_env()
    cfg.logging.level = "INFO"
    configure_logging(cfg, force=True)
    from provide.uterm.manager import ManagerConfig, create_manager_app
    _, manager = create_manager_app(ManagerConfig(port=0, log_level="critical"))
    asyncio.run(manager.run())
else:
    from provide.uterm.manager.cli import main
    main()
"""


def _run(path: Path, level: str, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-c", _PROGRAM, *args],
        cwd=path,
        env={
            "HOME": str(path),
            "XDG_CACHE_HOME": str(path),
            "XDG_CONFIG_HOME": str(path),
            "UTERM_DEV_TOKEN_PATH": str(path / "token"),
            "PROVIDE_LOG_LEVEL": level,
        },
        capture_output=True,
        text=True,
        timeout=20,
        check=False,
    )


@pytest.mark.parametrize("case", _SPEC["log_levels"])
def test_cli_level(tmp_path: Path, case: dict[str, str]) -> None:
    show = case["level"] in {"TRACE", "DEBUG", "INFO"}
    child = _run(tmp_path, "ERROR" if show else "INFO", "--log-level", case["value"])
    assert child.returncode == 0, child.stderr
    assert ("swarm_manager_starting" in child.stdout + child.stderr) == show
    level = "warning" if case["level"] == "WARN" else case["level"].lower()
    assert f"uvicorn-level {level}" in child.stdout


@pytest.mark.parametrize("value", _SPEC["invalid_log_levels"])
def test_invalid_cli_level(tmp_path: Path, value: str | None) -> None:
    child = _run(tmp_path, "INFO", "--log-level", *([] if value is None else [value]))
    assert child.returncode != 0
    assert "--log-level" in child.stderr
    assert "uvicorn-level" not in child.stdout


@pytest.mark.parametrize("level", ["INFO", "ERROR"])
def test_omitted_level_uses_the_sdk(tmp_path: Path, level: str) -> None:
    child = _run(tmp_path, level)
    assert child.returncode == 0, child.stderr
    assert ("swarm_manager_starting" in child.stdout + child.stderr) == (level == "INFO")


def test_embedded_manager_keeps_host_settings(tmp_path: Path) -> None:
    child = _run(tmp_path, "ERROR", "embedded")
    assert child.returncode == 0, child.stderr
    assert "swarm_manager_starting" in child.stdout + child.stderr
