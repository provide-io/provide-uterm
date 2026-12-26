#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the C# port's flip gate takes for a killed mutant.

``dotnet`` ends with 1 for a failed assertion, for a test host that was killed,
for one that ran out of memory and for a build that could not write its output.
The gate used to take each of them for a kill, so a machine in trouble made it
pass. These tests pin what tells them apart: the compiler's messages about the
mutated file, and the results file of a whole test run.
"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

_REPO = Path(__file__).resolve().parents[3]
_CI = _REPO / "packages" / "provide-uterm-csharp" / "ci"
_NS = "http://microsoft.com/schemas/VisualStudio/TeamTest/2010"
_CRASH = "The active test run was aborted. Reason: Test host process crashed : Process path: /x/dotnet"


@pytest.fixture(scope="module")
def gate() -> Any:
    spec = importlib.util.spec_from_file_location("csharp_mutation_gate", _CI / "mutation_gate.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["csharp_mutation_gate"] = module
    sys.path.insert(0, str(_CI))  # where it finds the module it shares with the test runs
    try:
        spec.loader.exec_module(module)
    finally:
        sys.path.remove(str(_CI))
    return module


@pytest.fixture(scope="module")
def stryker() -> Any:
    spec = importlib.util.spec_from_file_location("csharp_stryker_gate_verdict", _CI / "stryker_gate.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _trx(path: Path, passed: int, failures: tuple[str, ...] = (), info: str = "") -> Path:
    """A results file as ``dotnet test --logger trx`` writes it."""
    rows = ['<UnitTestResult testName="t" outcome="Passed" />'] * passed
    rows += [
        f'<UnitTestResult testName="t" outcome="Failed"><Output><ErrorInfo><Message>{message}</Message></ErrorInfo></Output></UnitTestResult>'
        for message in failures
    ]
    executed = passed + len(failures)
    path.write_text(
        f'<?xml version="1.0" encoding="utf-8"?><TestRun xmlns="{_NS}"><Results>{"".join(rows)}</Results>'
        f'<ResultSummary outcome="{"Failed" if failures or info else "Completed"}">'
        f'<Counters total="{executed}" executed="{executed}" passed="{passed}" failed="{len(failures)}" />'
        f'<RunInfos><RunInfo outcome="Error"><Text>{info}</Text></RunInfo></RunInfos></ResultSummary></TestRun>',
        encoding="utf-8",
    )
    return path


class TestTests:
    def test_a_failed_assertion_kills(self, gate: Any, tmp_path: Path) -> None:
        run = gate.read_results(_trx(tmp_path / "r", 4, ("Assert.Equal() Failure: Values differ",)))
        assert gate.verdict_of_tests(run, 5)[0] == "KILLED"

    def test_an_exception_of_the_product_kills(self, gate: Any, tmp_path: Path) -> None:
        run = gate.read_results(_trx(tmp_path / "r", 4, ("System.NullReferenceException : Object reference",)))
        assert gate.verdict_of_tests(run, 5)[0] == "KILLED"

    def test_all_passed_lives(self, gate: Any, tmp_path: Path) -> None:
        assert gate.verdict_of_tests(gate.read_results(_trx(tmp_path / "r", 5)), 5)[0] == "LIVED"

    @pytest.mark.parametrize(
        "message",
        [
            "System.OutOfMemoryException : Insufficient memory to continue the execution of the program.",
            "System.IO.IOException : No space left on device",
            "System.Net.Sockets.SocketException : Can't assign requested address",
            "System.Threading.Tasks.TaskCanceledException : A task was canceled.",
            "System.TimeoutException : The operation has timed out.",
        ],
    )
    def test_a_machine_in_trouble_says_nothing(self, gate: Any, tmp_path: Path, message: str) -> None:
        verdict, why = gate.verdict_of_tests(gate.read_results(_trx(tmp_path / "r", 4, (message,))), 5)
        assert verdict == "NO RESULT"
        assert message in why

    def test_an_assertion_next_to_such_trouble_kills(self, gate: Any, tmp_path: Path) -> None:
        run = gate.read_results(_trx(tmp_path / "r", 3, ("System.OutOfMemoryException : x", "Assert.True() Failure")))
        assert gate.verdict_of_tests(run, 5)[0] == "KILLED"

    @pytest.mark.parametrize("failures", [(), ("Assert.True() Failure",)])
    def test_a_test_host_that_was_ended_says_nothing(
        self, gate: Any, tmp_path: Path, failures: tuple[str, ...]
    ) -> None:
        run = gate.read_results(_trx(tmp_path / "r", 0, failures, _CRASH))
        verdict, why = gate.verdict_of_tests(run, len(failures))
        assert verdict == "NO RESULT"
        assert "crashed" in why

    def test_a_run_that_is_not_whole_says_nothing(self, gate: Any, tmp_path: Path) -> None:
        run = gate.read_results(_trx(tmp_path / "r", 2, ("Assert.True() Failure",)))
        assert gate.verdict_of_tests(run, 5) == ("NO RESULT", "3 tests ran instead of 5")

    def test_a_missing_or_broken_file_says_nothing(self, gate: Any, tmp_path: Path) -> None:
        assert gate.verdict_of_tests(gate.read_results(tmp_path / "none"), 5)[0] == "NO RESULT"
        broken = tmp_path / "broken"
        broken.write_text("<TestRun", encoding="utf-8")
        assert gate.verdict_of_tests(gate.read_results(broken), 5)[0] == "NO RESULT"


class TestBuilds:
    def test_errors_of_the_compiler_about_the_mutated_file(self, gate: Any) -> None:
        path = gate.PERIMETER[0]
        assert gate.verdict_of_build(1, f"{path}(73,1): error CS1519: Invalid token\n", path)[0] == "NO COMPILE"

    @pytest.mark.parametrize(
        "output",
        [
            "CSC : error CS2012: Cannot open '/x/Provide.Uterm.dll' for writing\n",
            "/x/Other.cs(1,1): error CS0103: The name 'y' does not exist\n",
            "MSBUILD : error MSB4166: Child node exited prematurely\n",
            "",
        ],
    )
    def test_any_other_failed_build_says_nothing(self, gate: Any, output: str) -> None:
        assert gate.verdict_of_build(1, output, gate.PERIMETER[0])[0] == "NO RESULT"

    def test_a_build_ended_by_a_signal_says_nothing(self, gate: Any) -> None:
        path = gate.PERIMETER[0]
        assert gate.verdict_of_build(-9, f"{path}(73,1): error CS1519: x\n", path)[0] == "NO RESULT"

    def test_a_good_build_goes_on_to_the_tests(self, gate: Any) -> None:
        assert gate.verdict_of_build(0, "", gate.PERIMETER[0]) is None


class TestGate:
    """The whole run, with ``dotnet`` replaced."""

    @pytest.fixture
    def perimeter(self, gate: Any, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
        source = tmp_path / "src" / "One.cs"
        source.parent.mkdir()
        source.write_text("return a && b;\n", encoding="utf-8")
        monkeypatch.setattr(gate, "SRC", source.parent)
        monkeypatch.setattr(gate, "PERIMETER", (source,))
        monkeypatch.setattr(gate, "ALLOWLIST_FILE", tmp_path / "none.toml")
        monkeypatch.setattr(sys, "argv", ["mutation_gate.py"])
        return source

    def _run(self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path, runs: list[Any]) -> int:
        monkeypatch.setattr(gate, "build", lambda: (0, ""))
        monkeypatch.setattr(gate, "run_tests", lambda _limit: runs.pop(0))
        return int(gate.main())

    def test_it_needs_the_unmutated_tests_to_pass(
        self, gate: Any, perimeter: Path, monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capsys: Any
    ) -> None:
        red = gate.read_results(_trx(tmp_path / "r", 4, ("Assert.True() Failure",)))
        assert self._run(gate, monkeypatch, tmp_path, [red]) == 2
        assert "without a mutation" in capsys.readouterr().err

    def test_it_needs_tests(self, gate: Any, perimeter: Path, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
        assert self._run(gate, monkeypatch, tmp_path, [gate.read_results(_trx(tmp_path / "r", 0))]) == 2

    def test_a_mutant_without_a_result_is_no_success(
        self, gate: Any, perimeter: Path, monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capsys: Any
    ) -> None:
        green = gate.read_results(_trx(tmp_path / "g", 5))
        crash = gate.read_results(_trx(tmp_path / "c", 0, (), _CRASH))
        assert self._run(gate, monkeypatch, tmp_path, [green, crash, green]) == 2
        said = capsys.readouterr()
        assert "PASSED" not in said.out
        assert "One.cs:1" in said.err
        assert perimeter.read_text(encoding="utf-8") == "return a && b;\n"

    def test_a_kill_is_one(self, gate: Any, perimeter: Path, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
        green = gate.read_results(_trx(tmp_path / "g", 5))
        red = gate.read_results(_trx(tmp_path / "r", 4, ("Assert.True() Failure",)))
        assert self._run(gate, monkeypatch, tmp_path, [green, red, green]) == 0

    def test_tests_that_never_end_are_stopped(self, gate: Any, monkeypatch: pytest.MonkeyPatch) -> None:
        def hang(*_args: object, **kwargs: Any) -> None:
            raise subprocess.TimeoutExpired(cmd="dotnet", timeout=kwargs["timeout"])

        monkeypatch.setattr(gate.subprocess, "run", hang)
        run = gate.run_tests(7.0)
        assert gate.verdict_of_tests(run, 5) == ("NO RESULT", "the tests did not end within 7 s")


class TestStryker:
    def test_a_kill_without_a_test_is_none(self, stryker: Any) -> None:
        assert stryker.effective_status({"status": "Killed", "killedBy": []}) == "KilledByNoTest"
        assert stryker.effective_status({"status": "Killed"}) == "KilledByNoTest"
        assert stryker.effective_status({"status": "Killed", "killedBy": ["1"]}) == "Killed"
        assert stryker.effective_status({"status": "Survived"}) == "Survived"

    def test_the_unmutated_tests_have_to_pass(self, stryker: Any) -> None:
        text = stryker.STRYKER_CONFIG.read_text(encoding="utf-8")
        assert '"break-on-initial-test-failure": true' in text
