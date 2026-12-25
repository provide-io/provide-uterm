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
