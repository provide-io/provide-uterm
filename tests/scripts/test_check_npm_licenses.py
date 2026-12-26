#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for the licence check of the npm packages that ship."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

import pytest

_ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("check_npm_licenses", _ROOT / "ci" / "check_npm_licenses.py")
assert _spec is not None and _spec.loader is not None
check_npm_licenses = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(check_npm_licenses)


def _refused(tmp_path: Path, packages: dict[str, dict[str, object]]) -> list[str]:
    lock = tmp_path / "package-lock.json"
    lock.write_text(json.dumps({"packages": packages}), encoding="utf-8")
    refused, _count = check_npm_licenses.refused_packages(lock)
    return refused  # type: ignore[no-any-return]


def test_what_ships_from_this_repository_passes() -> None:
    refused, count = check_npm_licenses.refused_packages(_ROOT / "package-lock.json")
    assert refused == []
    assert count > 0


def test_a_licence_that_is_not_on_the_list_is_refused_with_where_it_is(tmp_path: Path) -> None:
    packages = {"node_modules/a/node_modules/@b/c": {"version": "1.0.0", "license": "GPL-2.0-only"}}
    assert _refused(tmp_path, packages) == ["node_modules/a/node_modules/@b/c 1.0.0: GPL-2.0-only"]


def test_a_package_that_states_no_licence_is_refused(tmp_path: Path) -> None:
    assert _refused(tmp_path, {"node_modules/a": {"version": "1.0.0"}}) == ["node_modules/a 1.0.0: states no licence"]


@pytest.mark.parametrize(("version", "count"), [("1.17.0", 0), ("1.18.0", 1)])
def test_a_licence_read_by_hand_counts_for_the_version_that_was_read(tmp_path: Path, version: str, count: int) -> None:
    assert len(_refused(tmp_path, {"node_modules/ssh2": {"version": version}})) == count


@pytest.mark.parametrize(("version", "count"), [("2.0.1", 0), ("2.0.2", 1)])
def test_a_licence_read_by_hand_goes_before_the_name_that_npm_gives(tmp_path: Path, version: str, count: int) -> None:
    packages = {"node_modules/argparse": {"version": version, "license": "Python-2.0"}}
    assert len(_refused(tmp_path, packages)) == count


@pytest.mark.parametrize(
    "package",
    [
        {"version": "1.0.0", "license": "MIT"},
        {"version": "1.0.0", "license": "GPL-2.0-only", "dev": True},
        {"link": True, "resolved": "packages/a"},
    ],
)
def test_what_is_allowed_or_does_not_ship_passes(tmp_path: Path, package: dict[str, object]) -> None:
    assert _refused(tmp_path, {"": {}, "packages/a": {"version": "1.0.0"}, "node_modules/a": package}) == []


def test_an_optional_package_ships_even_if_a_tool_wants_it_too(tmp_path: Path) -> None:
    assert len(_refused(tmp_path, {"node_modules/a": {"version": "1.0.0", "devOptional": True}})) == 1
