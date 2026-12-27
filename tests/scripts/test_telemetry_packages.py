#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every distribution declares the telemetry SDK it imports, including the fuzz build."""

from __future__ import annotations

import ast
import tomllib
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
PACKAGES = ROOT / "packages"
RUST = PACKAGES / "provide-uterm-rust"
VERSION = "0.12.0"


def locked(path: Path) -> list[str]:
    packages = tomllib.loads(path.read_text())["package"]
    return [pkg["version"] for pkg in packages if pkg["name"] == "provide-telemetry"]


@pytest.mark.parametrize("lock", [RUST / "Cargo.lock", RUST / "fuzz/Cargo.lock", ROOT / "uv.lock"])
def test_telemetry_release(lock: Path) -> None:
    assert locked(lock) == [VERSION]


@pytest.mark.parametrize("manifest", [ROOT / "pyproject.toml", *sorted(PACKAGES.glob("*/pyproject.toml"))])
def test_python_distributions_declare_telemetry(manifest: Path) -> None:
    dependencies = tomllib.loads(manifest.read_text())["project"]["dependencies"]
    assert f"provide-telemetry>={VERSION}" in dependencies


def test_application_logs_use_the_sdk() -> None:
    # The two framework loggers only install filters for third-party diagnostics.
    framework_filters = {"server/_http.py", "server/ws_denial.py"}
    bypasses = []
    for source in sorted(PACKAGES.glob("*/src/provide/uterm/**/*.py")):
        code = source.read_text()
        if "logging" not in code and "structlog" not in code:
            continue
        if "/".join(source.parts[-2:]) in framework_filters:
            continue
        for node in ast.walk(ast.parse(code)):
            if isinstance(node, ast.Import):
                modules = [alias.name for alias in node.names]
            elif isinstance(node, ast.ImportFrom):
                modules = [node.module or ""]
            else:
                continue
            if any(name.split(".")[0] in {"logging", "structlog"} for name in modules):
                bypasses.append(source.relative_to(ROOT).as_posix())
    assert not bypasses
