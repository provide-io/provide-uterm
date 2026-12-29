#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Verify the standalone manager's actual SDK output in fresh processes."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def check(binary: Path, level: str, *flags: str, visible: bool | None) -> None:
    with tempfile.TemporaryDirectory() as directory:
        env = {
            key: os.environ[key]
            for key in ("PATH", "DOTNET_ROOT", "DOTNET_ROLL_FORWARD", "SystemRoot")
            if key in os.environ
        }
        env.update(
            HOME=directory,
            USERPROFILE=directory,
            XDG_CACHE_HOME=directory,
            XDG_CONFIG_HOME=directory,
            UTERM_DEV_TOKEN_PATH=str(Path(directory) / "token"),
            PROVIDE_LOG_LEVEL=level,
            DOTNET_CLI_TELEMETRY_OPTOUT="1",
        )
        child = subprocess.run(
            ["dotnet", str(binary), "--once", "--host", "127.0.0.1", "--port", "0", *flags],
            cwd=directory,
            env=env,
            timeout=20,
            capture_output=True,
            text=True,
            check=False,
        )
    started = "swarm_manager_starting" in child.stdout + child.stderr
    expected = 2 if visible is None else 0
    if (
        child.returncode != expected
        or started != bool(visible)
        or (visible is None and "--log-level" not in child.stderr)
    ):
        raise SystemExit(
            f"Unexpected manager output for {flags!r} under {level}, exit {child.returncode}, startup {started}"
        )


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    cases = json.loads((Path(__file__).resolve().parents[3] / "spec/manager_log_levels.json").read_text())
    for case in cases["log_levels"]:
        show = case["level"] in {"TRACE", "DEBUG", "INFO"}
        check(binary, "ERROR" if show else "INFO", "--log-level", case["value"], visible=show)
    for value in cases["invalid_log_levels"]:
        check(binary, "INFO", "--log-level", *([] if value is None else [value]), visible=None)
    for level in ("INFO", "ERROR"):
        check(binary, level, visible=level == "INFO")
    print("Manager logging and startup checks passed.")


if __name__ == "__main__":
    main()
