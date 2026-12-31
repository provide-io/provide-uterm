#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The documented installation paths must each provide the server's detector."""

import tomllib
from pathlib import Path

import pytest


@pytest.mark.parametrize("extra", ["cli", "server", "all"])
def test_server_installs_include_annotation(extra: str) -> None:
    root = Path(__file__).resolve().parents[2]
    manifest = root / "packages/provide-uterm-server/pyproject.toml"
    project = tomllib.loads(manifest.read_text(encoding="utf-8"))["project"]
    requirements = project["dependencies"] + project["optional-dependencies"][extra]
    version = manifest.with_name("VERSION").read_text(encoding="utf-8").strip()
    assert f"provide-uterm-annotation>={version}" in requirements
