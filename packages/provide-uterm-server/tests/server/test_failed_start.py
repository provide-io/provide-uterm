#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A server whose start fails after its database was opened ends, and says why."""

from __future__ import annotations

import asyncio
import json
import os
import socket
import sqlite3
import subprocess
import sys
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.control.plane import ControlPlaneConfig, bootstrap_control_plane
from provide.uterm.defaults import TerminalDefaults

if TYPE_CHECKING:
    from pathlib import Path

#: A child that has not ended by then hangs, and is killed.
LIMIT_S = 60


def _start(folder: Path, config: dict[str, Any], database: Path) -> subprocess.CompletedProcess[str]:
    """Start the server on a port that somebody else has."""
    lines = [f"[control_plane]\nbackend = 'sqlite'\ndatabase_url = {json.dumps(str(database))}"]
    lines += [
        f"[{name}]\n" + "\n".join(f"{k} = {json.dumps(v)}" for k, v in part.items()) for name, part in config.items()
    ]
    (folder / "server.toml").write_text("\n".join(lines), encoding="utf-8")
    home = {name: str(folder) for name in ("HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME")}
    home["UTERM_DEV_TOKEN_PATH"] = str(folder / "dev_token")
    with socket.create_server((TerminalDefaults.SERVER_HOST, 0)) as taken:
        port = str(taken.getsockname()[1])
        return subprocess.run(
            [sys.executable, "-m", "provide.uterm.server.cli", "--config", str(folder / "server.toml"), "--port", port],
            env={"PATH": os.environ["PATH"], **home},
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=LIMIT_S,
            check=False,
        )


async def _migrated(database: Path) -> None:
    plane = await bootstrap_control_plane(ControlPlaneConfig(backend="sqlite", database_url=str(database)))
    await plane.migrate()
    await plane.close()


@pytest.mark.timeout(LIMIT_S * 2)
def test_a_port_that_is_taken(tmp_path: Path) -> None:
    ended = _start(tmp_path, {}, tmp_path / "plane.db")
    assert ended.returncode == 3, ended.stdout
    assert "address already in use" in ended.stdout


@pytest.mark.timeout(LIMIT_S * 2)
def test_a_migration_that_fails(tmp_path: Path) -> None:
    database = tmp_path / "plane.db"
    asyncio.run(_migrated(database))
    with sqlite3.connect(database) as plane:
        plane.execute("DELETE FROM cp_schema_version WHERE version > 4")
        plane.execute("DROP TABLE cp_resume_tokens")
        plane.execute("CREATE VIEW cp_resume_tokens AS SELECT 1")
    plane.close()
    ended = _start(tmp_path, {}, database)
    assert ended.returncode == 3, ended.stdout
    assert "failed to apply control-plane migration: use DROP VIEW" in ended.stdout


@pytest.mark.timeout(LIMIT_S * 2)
def test_a_setting_that_is_judged_late(tmp_path: Path) -> None:
    ended = _start(tmp_path, {"audit": {"chain_enabled": True, "chain_file": str(tmp_path)}}, tmp_path / "plane.db")
    assert ended.returncode == 3, ended.stdout
    assert "Is a directory" in ended.stdout
