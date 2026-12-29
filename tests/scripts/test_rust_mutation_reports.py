# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""A Rust mutation report must account for its whole selection."""

import json
import runpy
import tomllib
from fnmatch import fnmatchcase
from pathlib import Path

import pytest

GATE = Path(__file__).resolve().parents[2] / "packages/provide-uterm-rust/ci/mutation_gate.py"


@pytest.mark.parametrize(
    ("selected", "reported", "log", "expected"),
    [
        ([], [], "", 1),
        (["a", "b"], ["a"], "", 1),
        (["a", "b"], ["a", "a"], "", 1),
        (["a"], ["a"], "process exited (signal: 9, SIGKILL: kill)", 1),
        (["a"], ["a"], "test one ... FAILED", 0),
    ],
)
def test_score(tmp_path: Path, selected: list[str], reported: list[str], log: str, expected: int) -> None:
    score = runpy.run_path(str(GATE))["score"]
    score.__globals__.update(CRATE=tmp_path, load_allowlist=dict)
    if selected:
        report = tmp_path / "mutants.out.hub" / "mutants.out"
        report.mkdir(parents=True)
        (report / "mutants.json").write_text(json.dumps([{"name": name} for name in selected]))
        outcomes = [{"scenario": "Baseline", "summary": "Success"}]
        outcomes.extend(
            {"scenario": {"Mutant": {"name": name}}, "summary": "CaughtMutant", "log_path": "case.log"}
            for name in reported
        )
        (report / "outcomes.json").write_text(json.dumps({"outcomes": outcomes}))
        (report / "case.log").write_text(log)
    keys = dict.fromkeys(selected, ("src/hub/lease.rs", "", "", "", "", 1))
    assert score(keys) == expected
    if expected == 0:
        assert score(keys, set(selected)) == 0
        assert score(keys, set()) == 1


def test_reviewed_files_remain_in_mutation_scope() -> None:
    gate = runpy.run_path(str(GATE))
    globs = tomllib.loads(gate["CONFIG"].read_text(encoding="utf-8"))["examine_globs"]
    reviewed = {key[0] for key in gate["load_allowlist"]()}
    assert not {path for path in reviewed if not any(fnmatchcase(path, glob) for glob in globs)}


def test_patterns_run_in_core_slice() -> None:
    gate = runpy.run_path(str(GATE))
    assert gate["part_of"]("src/patterns/**") == "core"
    assert gate["part_of"]("src/patterns/parse.rs") == "core"
