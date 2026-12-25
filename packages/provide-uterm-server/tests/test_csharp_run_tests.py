#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A C# test run in which no test ran is a failure.

``dotnet test`` ends with 0 when the filter matches nothing and, with
``--no-build``, when the tests were never built.
"""

from __future__ import annotations

import importlib
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

_REPO = Path(__file__).resolve().parents[3]
_CSHARP = _REPO / "packages" / "provide-uterm-csharp"
_CI = _CSHARP / "ci"

# A stand-in for ``dotnet``: writes the results it is told to, and its arguments.
_DOTNET = """
import json, os, sys
arguments = sys.argv[1:]
open(os.environ["SAID"], "w").write(json.dumps(arguments))
name = next(one for one in arguments if one.startswith("trx;LogFileName=")).partition("=")[2]
executed = os.environ["EXECUTED"]
if executed:
    open(name, "w").write(f'<TestRun xmlns="x"><ResultSummary><Counters executed="{executed}" /></ResultSummary></TestRun>')
sys.exit(int(os.environ["CODE"]))
"""


@pytest.fixture(autouse=True)
def _ci_scripts(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.syspath_prepend(str(_CI))


def _run(
    tmp_path: Path, executed: str, code: int, *arguments: str
) -> tuple[subprocess.CompletedProcess[str], list[str]]:
    import json

    fake = tmp_path / "dotnet.py"
    fake.write_text(_DOTNET, encoding="utf-8")
    said = tmp_path / "said"
    done = subprocess.run(
        [sys.executable, str(_CI / "run_tests.py"), sys.executable, str(fake), "test", *arguments],
        env={"SAID": str(said), "EXECUTED": executed, "CODE": str(code), "PATH": ""},
        capture_output=True,
        text=True,
        check=False,
    )
    return done, json.loads(said.read_text(encoding="utf-8"))


@pytest.mark.parametrize(
    ("executed", "code", "expected"), [("5", 0, 0), ("0", 0, 1), ("", 0, 1), ("5", 1, 1), ("0", 3, 3)]
)
def test_a_run_without_tests_fails(tmp_path: Path, executed: str, code: int, expected: int) -> None:
    done, _ = _run(tmp_path, executed, code)
    assert done.returncode == expected
    assert ("no test ran" in done.stderr) == (code == 0 and expected == 1)


def test_the_options_of_the_test_host_stay_last(tmp_path: Path) -> None:
    _, said = _run(tmp_path, "1", 0, "--filter", "x", "--", "xUnit.MaxParallelThreads=1")
    assert said[:3] == ["test", "--filter", "x"]
    assert said[3] == "--logger"
    assert said[5:] == ["--", "xUnit.MaxParallelThreads=1"]


def test_every_run_of_the_makefile_is_counted() -> None:
    makefile = (_CSHARP / "Makefile").read_text(encoding="utf-8")
    runs = [line.strip() for line in makefile.splitlines() if "$(DOTNET) test" in line]
    assert runs[0] == "RUN_TESTS = python3 ci/run_tests.py $(DOTNET) test"
    # The only other one lists the tests, for a check that wants to see some.
    assert len(runs) == 2
    assert "--list-tests" in runs[1]


class TestBatches:
    @pytest.fixture
    def check(self) -> Any:
        return importlib.import_module("check_test_batches")

    def test_a_clause_that_selects_nothing_is_named(self, check: Any) -> None:
        assert check.idle(["N.HubTests.A", "N.CliTests.B"], ["Hub", "Gone", "Cli"]) == ["Gone"]

    def test_it_fails_the_check(self, check: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any) -> None:
        import io

        makefile = tmp_path / "Makefile"
        makefile.write_text("TEST_BATCH_1 := FullyQualifiedName~Hub|FullyQualifiedName~Gone\n", encoding="utf-8")
        listing = "The following Tests are available:\n    N.HubTests.A\n"
        monkeypatch.setattr(sys, "stdin", io.StringIO(listing))
        assert check.main(["check", str(makefile)]) == 1
        assert "Gone" in capsys.readouterr().err
