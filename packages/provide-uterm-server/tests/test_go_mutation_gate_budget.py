#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Regression tests for the Go mutation gate's wall-clock budget.

``packages/provide-uterm-go/ci/mutation_gate.py`` is a CI script (outside any
coverage perimeter), so it is loaded via importlib and its pure budget logic is
exercised directly — the same approach as
``test_mutation_gate_allowlist.py``.

Why these exist: on 2026-08-03 the ``go-mutation-gate`` job ran 25 minutes and
was killed at its 20-minute limit, having printed nothing about where it was.
Its four previous runs took five minutes each, and a re-run of the identical
commit passed in 4m51s. Two things made a slow runner unreportable:

* ``run_gremlins`` ran the subprocess with no timeout, so a package that stops
  making progress takes the job down rather than failing;
* the per-package line was printed only after that package finished, so a run
  killed mid-package said nothing at all.

The gate now loses that race deliberately, and names the package.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

_GATE = Path(__file__).resolve().parents[3] / "packages" / "provide-uterm-go" / "ci" / "mutation_gate.py"


def _load() -> Any:
    spec = importlib.util.spec_from_file_location("go_mutation_gate", _GATE)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["go_mutation_gate"] = module
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def gate() -> Any:
    return _load()


class TestRemainingBudget:
    def test_counts_down_from_the_start(self, gate: Any) -> None:
        assert gate.remaining_budget(900.0, started_at=100.0, now=100.0) == 900.0
        assert gate.remaining_budget(900.0, started_at=100.0, now=400.0) == 600.0

    def test_never_goes_negative(self, gate: Any) -> None:
        # A negative budget passed on as a subprocess timeout would raise
        # rather than fail the gate, which is a crash where a verdict belongs.
        assert gate.remaining_budget(900.0, started_at=100.0, now=5000.0) == 0.0


class TestPackageTimeout:
    def test_uses_the_package_cap_when_budget_is_ample(self, gate: Any) -> None:
        assert gate.package_timeout(300.0, budget_left=900.0) == 300.0

    def test_uses_what_is_left_when_the_budget_is_shorter(self, gate: Any) -> None:
        # The point of the budget: the last package must not be allowed to run
        # past it and hand the kill back to the job's timeout.
        assert gate.package_timeout(300.0, budget_left=45.0) == 45.0

    def test_is_zero_once_the_budget_is_spent(self, gate: Any) -> None:
        assert gate.package_timeout(300.0, budget_left=0.0) == 0.0


class TestRunGremlinsTimeout:
    def test_a_hung_package_raises_naming_itself(self, gate: Any, monkeypatch: pytest.MonkeyPatch) -> None:
        def hang(*_args: object, **kwargs: object) -> None:
            raise subprocess.TimeoutExpired(cmd="gremlins", timeout=float(kwargs["timeout"]))  # type: ignore[arg-type]

        monkeypatch.setattr(gate.subprocess, "run", hang)

        with pytest.raises(gate.GateTimeoutError) as raised:
            gate.run_gremlins("colors", coefficient=100, timeout_s=12.0)

        message = str(raised.value)
        assert "colors" in message, "a timeout that does not name the package is the report that started this"
        assert "12" in message

    def test_the_message_offers_both_readings(self, gate: Any, monkeypatch: pytest.MonkeyPatch) -> None:
        # A slow runner and a stuck package produce the same symptom, and the
        # gate cannot tell them apart — so it must not assert one of them.
        def hang(*_args: object, **kwargs: object) -> None:
            raise subprocess.TimeoutExpired(cmd="gremlins", timeout=float(kwargs["timeout"]))  # type: ignore[arg-type]

        monkeypatch.setattr(gate.subprocess, "run", hang)

        with pytest.raises(gate.GateTimeoutError) as raised:
            gate.run_gremlins("colors", coefficient=100, timeout_s=1.0)

        message = str(raised.value)
        assert "timeout-coefficient" in message
        assert "progress" in message

    def test_captured_output_survives_the_kill(self, gate: Any, monkeypatch: pytest.MonkeyPatch, capsys: Any) -> None:
        # Captured output is otherwise lost when the child is killed, which is
        # why the original failure had nothing to read.
        def hang(*_args: object, **kwargs: object) -> None:
            raise subprocess.TimeoutExpired(
                cmd="gremlins",
                timeout=float(kwargs["timeout"]),  # type: ignore[arg-type]
                output=b"mutating colors/sgr.go\n",
                stderr=b"warning: slow baseline\n",
            )

        monkeypatch.setattr(gate.subprocess, "run", hang)

        with pytest.raises(gate.GateTimeoutError):
            gate.run_gremlins("colors", coefficient=100, timeout_s=1.0)

        captured = capsys.readouterr()
        assert "mutating colors/sgr.go" in captured.out
        assert "slow baseline" in captured.err


class TestDecoded:
    def test_bytes_become_text(self, gate: Any) -> None:
        assert gate._decoded(b"hello") == "hello"

    def test_text_is_left_alone(self, gate: Any) -> None:
        assert gate._decoded("hello") == "hello"

    def test_nothing_captured_is_empty(self, gate: Any) -> None:
        assert gate._decoded(None) == ""

    def test_undecodable_bytes_do_not_raise(self, gate: Any) -> None:
        # The child was killed mid-write, so the tail can be a partial rune.
        # Losing the diagnostic to a decode error would be the worst outcome.
        assert gate._decoded(b"ok\xff") == "ok�"


class TestMutationWorkerLimit:
    @pytest.mark.parametrize(
        ("value", "expected"),
        [(None, 4), ("bad", 1), ("", 1), ("0", 1), ("-1", 1), ("1", 1), ("2", 2), ("4", 4), ("24", 4)],
    )
    def test_worker_limit(self, gate: Any, value: str | None, expected: int) -> None:
        env = {} if value is None else {"GOMAXPROCS": value}
        assert gate.worker_limit("frames", env) == expected

    @pytest.mark.parametrize("package", ["server", "cli", "egress", "withdrawal"])
    def test_real_connections_run_serially(self, gate: Any, package: str) -> None:
        assert gate.worker_limit(package, {"GOMAXPROCS": "4"}) == 1

    def test_limit_is_a_gremlins_flag(self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
        monkeypatch.setenv("GOMAXPROCS", "2")
        monkeypatch.setattr(gate, "MODULE_ROOT", tmp_path)

        def capture(cmd: list[str], **_kwargs: Any) -> None:
            assert cmd[cmd.index("--workers") + 1] == "2"
            raise subprocess.TimeoutExpired(cmd="gremlins", timeout=1.0)

        monkeypatch.setattr(gate.subprocess, "run", capture)
        with pytest.raises(gate.GateTimeoutError):
            gate.run_gremlins("frames", coefficient=100, timeout_s=1.0)


class TestGremlinsEnv:
    def test_vet_is_switched_off(self, gate: Any) -> None:
        # A vet finding exits 1, which gremlins records as KILLED: a mutant must
        # be caught by a test, not by vet.
        assert "-vet=off" in gate.gremlins_env({})["GOFLAGS"].split()

    def test_test_results_are_not_cached(self, gate: Any) -> None:
        # gremlins derives every mutant's timeout from how long its coverage
        # run took. A cached result takes well under a second, which leaves a
        # slow mutant build a leash it cannot meet.
        assert "-count=1" in gate.gremlins_env({})["GOFLAGS"].split()

    def test_goflags_already_set_are_kept(self, gate: Any) -> None:
        env = gate.gremlins_env({"GOFLAGS": "-mod=mod", "PATH": "/bin"})
        assert env["GOFLAGS"] == f"-mod=mod {gate.GO_TEST_FLAGS}"
        assert env["PATH"] == "/bin"

    def test_baseline_and_mutants_use_same_fixtures(
        self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
    ) -> None:
        source = tmp_path / "packages" / "go"
        source.mkdir(parents=True)
        (source / "go.mod").touch()
        corpus = tmp_path / "packages" / "provide-uterm-ts" / "testdata"
        corpus.mkdir(parents=True)
        monkeypatch.setattr(gate, "MODULE_ROOT", source)
        monkeypatch.setenv("UTERM_TEST_REPO_ROOT", "stale")

        def capture(*_args: object, **kwargs: Any) -> None:
            baseline = Path(kwargs["cwd"])
            assert (baseline / "go.mod").is_file()
            assert not (baseline.parent / "provide-uterm-ts").exists()
            assert Path(kwargs["env"]["UTERM_TEST_REPO_ROOT"]) == tmp_path
            raise subprocess.TimeoutExpired(cmd="gremlins", timeout=1.0)

        monkeypatch.setattr(gate.subprocess, "run", capture)
        with pytest.raises(gate.GateTimeoutError):
            gate.run_gremlins("frames", coefficient=100, timeout_s=1.0)

    def test_gremlins_is_run_with_it(self, gate: Any, monkeypatch: pytest.MonkeyPatch) -> None:
        seen: dict[str, Any] = {}

        def capture(*_args: object, **kwargs: object) -> None:
            seen.update(kwargs)
            raise subprocess.TimeoutExpired(cmd="gremlins", timeout=1.0)

        monkeypatch.setattr(gate.subprocess, "run", capture)
        with pytest.raises(gate.GateTimeoutError):
            gate.run_gremlins("colors", coefficient=100, timeout_s=1.0)
        assert "-vet=off" in seen["env"]["GOFLAGS"]


class TestBudgetIsBelowTheJobTimeout:
    def test_the_default_budget_leaves_the_job_room_to_report(self, gate: Any) -> None:
        # Leave time to print the stalled package before the workflow stops.
        ci = Path(__file__).resolve().parents[3] / ".github" / "workflows" / "ci.yml"
        text = ci.read_text(encoding="utf-8")
        marker = text.index("go-mutation-gate:")
        block = text[marker : marker + 400]
        configured_minutes = int(block.split("timeout-minutes:")[1].split("\n")[0].strip())

        assert configured_minutes * 60 > gate.DEFAULT_BUDGET_S, (
            "the gate budget must expire first, or the job kills the run without a diagnostic"
        )


class TestMutationSelection:
    def test_registry_checks_recording_availability_with_and_without_a_store(self, gate: Any) -> None:
        # Both configurations reach the same statement but must return different values.
        name = "TestRecordingAvailableFollowsEnabledWhenAStoreIsWired"
        assert re.fullmatch(gate.test_pattern("cli", ("registry.go",)), name)
        assert any(
            f"func {name}(" in path.read_text(encoding="utf-8") for path in (gate.MODULE_ROOT / "cli").glob("*_test.go")
        )

    def test_only_dedicated_tests_match(self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
        package = tmp_path / "server"
        package.mkdir()
        monkeypatch.setattr(gate, "MODULE_ROOT", tmp_path)
        (package / "server_egress_test.go").write_text(
            "func TestURL(t *testing.T) {}\nfunc helper() {}\nfunc TestDNS(t *testing.T) {}\n"
        )
        (package / "other_test.go").write_text("func TestURLExtras(t *testing.T) {}\n")
        assert gate.test_pattern("server", ("server_egress.go",)) == "^(TestDNS|TestURL)$"
        assert gate.test_pattern("server", ()) is None
        assert gate.test_pattern("server", ("new_file.go",)) is None

    def test_no_matching_tests_fails(self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
        monkeypatch.setattr(gate, "MODULE_ROOT", tmp_path)
        with pytest.raises(RuntimeError, match="no tests"):
            gate.test_pattern("cli", ("registry.go",))

    @pytest.mark.parametrize("candidate", ["", "x/one.go:1.2,3.4 2 0", "x/one.go:3.4,5.6 2 1"])
    def test_an_omitted_or_uncovered_block_fails(self, gate: Any, candidate: str) -> None:
        full = "mode: set\nx/one.go:1.2,3.4 2 1\n"
        with pytest.raises(RuntimeError, match="coverage"):
            gate.compare_coverage(("one.go",), full, "mode: set\n" + candidate)

    def test_empty_full_baseline_fails(self, gate: Any) -> None:
        with pytest.raises(RuntimeError, match="coverage"):
            gate.compare_coverage(("one.go",), "mode: set\n", "mode: set\n")

    def test_only_scoped_files_must_match(self, gate: Any) -> None:
        full = "mode: set\nx/one.go:1.2,3.4 2 1\nx/other.go:2.1,3.5 1 1\n"
        gate.compare_coverage(("one.go",), full, "mode: set\nx/one.go:1.2,3.4 2 1\n")

    def test_gremlins_gets_selection_after_both_baselines(
        self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
    ) -> None:
        source = tmp_path / "cli"
        source.mkdir()
        (source / "registry_test.go").write_text("func TestKeep(t *testing.T) {}\n")
        monkeypatch.setattr(gate, "MODULE_ROOT", tmp_path)
        calls: list[str] = []

        def capture(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
            if cmd[1] == "test":
                calls.append(cmd[cmd.index("-run") + 1])
                output = next(arg.split("=", 1)[1] for arg in cmd if arg.startswith("-coverprofile="))
                Path(output).write_text("mode: set\nx/registry.go:1.2,3.4 2 1\n")
            else:
                calls.append(kwargs["env"]["GOFLAGS"].split()[-1])
                Path(cmd[cmd.index("-o") + 1]).write_text("{}")
            return subprocess.CompletedProcess(cmd, 0)

        monkeypatch.setattr(gate.subprocess, "run", capture)
        gate.run_gremlins("cli", 100, ("registry.go",))
        assert calls[0] == "."
        assert "TestKeep" in calls[1]
        assert calls[2] == f"-run={calls[1]}"

    def test_failure_before_mutation_is_fatal(self, gate: Any, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
        source = tmp_path / "cli"
        source.mkdir()
        (source / "registry_test.go").write_text("func TestKeep(t *testing.T) {}\n")
        monkeypatch.setattr(gate, "MODULE_ROOT", tmp_path)
        monkeypatch.setattr(gate.subprocess, "run", lambda cmd, **_: subprocess.CompletedProcess(cmd, 1))
        with pytest.raises(RuntimeError, match="full baseline failed"):
            gate.run_gremlins("cli", 100, ("registry.go",))
