#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every scoped mutation test list must be a subset of the root selection.

``scoped_test_selection`` only returns a scoped list when *every* selected
source path belongs to that one group. A changed-only run that mixes groups --
say ``rest_gui.py`` (bridge hub) with ``connector.py`` (not in any group) --
gets ``None`` and falls back to root ``[tool.mutmut]
pytest_add_cli_args_test_selection``. A suite listed only in the scoped tuple
is then silently dropped, and its file's mutants come back as ``no tests``.

That was live: the four ``rest_gui`` suites were added to
``BRIDGE_HUB_MUTATION_TESTS`` in 285f3b23 but never to the root list. Every
single-file leg (and every ``--paths`` run of that file alone) was green, while
a five-file changed-only run scored 93.77 with all 97 ``rest_gui`` mutants
untested. ``no tests`` is not in the gate's stats dict, so the failure printed
``survived: 0`` and an empty survivor list.
"""

from __future__ import annotations

import ast
import re
import sys
import tomllib
from pathlib import Path

import pytest

REPOSITORY_ROOT = Path(__file__).resolve().parents[2]
if str(REPOSITORY_ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(REPOSITORY_ROOT / "scripts"))

import mutation_gate_config

_SCOPED_LISTS = ("BRIDGE_HUB_MUTATION_TESTS", "OWN_SUITES_MUTATION_TESTS", "PROCESS_MANAGER_MUTATION_TESTS")


def _root_selection() -> set[str]:
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    return {str(entry) for entry in config["tool"]["mutmut"]["pytest_add_cli_args_test_selection"]}


@pytest.mark.parametrize("name", _SCOPED_LISTS)
def test_scoped_list_is_subset_of_root_selection(name: str) -> None:
    missing = sorted(set(getattr(mutation_gate_config, name)) - _root_selection())
    assert missing == [], f"{name} suites absent from root pytest_add_cli_args_test_selection: {missing}"


def test_a_file_with_suites_of_its_own_is_judged_by_those() -> None:
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    suites = mutation_gate_config.OWN_SUITES
    # The routes are on the perimeter as a directory.
    listed = {path for path in suites if "/routes/" not in path}
    assert listed <= set(config["tool"]["mutmut"]["source_paths"])
    one, other = "src/provide/uterm/server/gateway_pass.py", "src/provide/uterm/server/ssh_key_text.py"
    assert mutation_gate_config.scoped_test_selection([one]) == suites[one]
    assert mutation_gate_config.scoped_test_selection([one, other, one]) == (*suites[one], *suites[other])
    assert mutation_gate_config.scoped_test_selection([one, "src/provide/uterm/server/capture_state.py"]) is None


def test_every_selected_suite_is_in_the_copy_that_mutmut_runs() -> None:
    """pytest gives up on all of them for one it does not find, so nothing is checked."""
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))["tool"]["mutmut"]
    copied = [str(entry) for entry in config["also_copy"]]
    missing = [
        suite for suite in sorted(_root_selection()) if not any(f"{suite}/".startswith(f"{at}/") for at in copied)
    ]
    assert missing == []


def test_the_pty_shutdown_fixture_follows_the_selected_stop_suite() -> None:
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))["tool"]["mutmut"]
    assert "packages/provide-uterm-platform/tests/pty/test_connector_stop.py" in _root_selection()
    fixture = Path("spec/pty_shutdown.json")
    assert (REPOSITORY_ROOT / fixture).is_file()
    assert any(fixture.is_relative_to(entry) for entry in config["also_copy"])


def _relative_imports(suite: Path) -> set[Path]:
    """Where the modules are that *suite* names from where it is, relative to the repository."""
    found = set()
    for node in ast.walk(ast.parse(suite.read_text(encoding="utf-8"))):
        if isinstance(node, ast.ImportFrom) and node.level:
            beside = suite.parents[node.level - 1].joinpath(*(node.module or "").split("."))
            found.add(beside.relative_to(REPOSITORY_ROOT))
    return found


def test_whatever_a_selected_suite_imports_is_in_that_copy_too() -> None:
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))["tool"]["mutmut"]
    copied = [str(entry).removesuffix(".py") for entry in config["also_copy"]]
    missing = {
        f"{suite} imports {module}"
        for suite in _root_selection()
        for file in ([REPOSITORY_ROOT / suite] if suite.endswith(".py") else (REPOSITORY_ROOT / suite).rglob("*.py"))
        for module in _relative_imports(file)
        if not any(f"{module}/".startswith(f"{at}/") for at in copied)
    }
    assert missing == set()


def test_a_selected_suite_names_its_helpers_from_where_it_is() -> None:
    """The core package has a ``tests`` of its own, and in one run with it that name is the core's."""
    said = {
        suite
        for suite in _root_selection()
        if suite.endswith(".py")
        and re.search(r"^from tests\b", (REPOSITORY_ROOT / suite).read_text(encoding="utf-8"), re.MULTILINE)
    }
    assert said == set()


def test_every_file_of_the_perimeter_is_there() -> None:
    """mutmut makes no mutants of a path that leads nowhere, and the list still names it."""
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))["tool"]["mutmut"]
    assert [path for path in config["source_paths"] if not (REPOSITORY_ROOT / path).exists()] == []


def test_forkserver_leaves_collection_to_each_worker() -> None:
    """Collecting twice escapes backslashes twice in cached pytest parameter IDs.

    The stats pass selects the original IDs. Workers must import the application
    and collect those cases for the first time with their own mutant active.
    """
    config = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))["tool"]["mutmut"]
    assert config["process_isolation"] == "forkserver"
    assert config.get("forkserver_warmup", "collect") == "import"
    assert all(name.split(".")[0] not in {"provide", "tests"} for name in config["preload_modules"])
