#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The Worker imports nothing that needs a package it is deployed without.

The bundle has the other packages of this repository and none of theirs, so
no fastapi and no pydantic. A module that wants one of them can be imported in
every other test, and fails only where the Worker runs.
"""

from __future__ import annotations

import ast
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

from local_workerd import PACKAGE_ROOT, stage

_IMPORT_EACH = """
import importlib, sys
sys.path.insert(0, sys.argv[1])
for name in sys.argv[2:]:
    try:
        importlib.import_module(name)
    except ModuleNotFoundError as error:
        print(name, "needs", error.name)
"""


def _imported(source: Path) -> Iterator[str]:
    """The modules of this repository that a file imports, wherever in it."""
    for node in ast.walk(ast.parse(source.read_text(encoding="utf-8"))):
        if isinstance(node, ast.ImportFrom) and node.level == 0 and (node.module or "").startswith("provide.uterm"):
            yield str(node.module)
        elif isinstance(node, ast.Import):
            yield from (alias.name for alias in node.names if alias.name.startswith("provide.uterm"))


def test_every_import_works_in_the_bundle(tmp_path: Path) -> None:
    modules = {name for source in (PACKAGE_ROOT / "src").rglob("*.py") for name in _imported(source)}
    assert "provide.uterm.cloudflare.entry" in modules
    stage(tmp_path)
    command = [sys.executable, "-I", "-S", "-c", _IMPORT_EACH, str(tmp_path / "python_modules"), *sorted(modules)]
    ran = subprocess.run(command, capture_output=True, text=True, check=True, env={})
    assert ran.stdout == ""


def test_bundle_runs_the_sdk_and_honors_opt_out(tmp_path: Path) -> None:
    """A stub or a site-packages fallback cannot prove the bundle works."""
    stage(tmp_path)
    check = """
import sys
sys.path.insert(0, sys.argv[1])
from provide.telemetry import get_logger
get_logger("worker").warning("worker_sdk_ready")
"""
    command = [sys.executable, "-I", "-S", "-c", check, str(tmp_path / "python_modules")]
    for env in ({}, {"PROVIDE_CONSENT_LEVEL": "none"}, {"PROVIDE_SAMPLING_LOGS_RATE": "0"}):
        ran = subprocess.run(command, capture_output=True, text=True, check=True, env=env)
        assert ran.stdout == ""
        assert ("worker_sdk_ready" in ran.stderr) is (not env)
