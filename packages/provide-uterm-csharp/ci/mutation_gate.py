#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Mutation gate for the C# port — pure-library perimeter.

Mirrors the Go ``ci/mutation_gate.py`` bar: every applied mutant on the
perimeter must be KILLED by the filtered test suite, unless documented in
``mutation_equivalents.toml``.

Perimeter (deliberately small pure-logic surfaces with branchy ``&&``/``||``):
  * Policy/StrictPolicyEngine.cs
  * DeckMux/PresenceService.cs
  * Colors/Sgr.cs
  * Filters/Filters.cs (when it has boolean ops)

What counts as killed: a test that failed in a run that is whole. ``dotnet``
ends with 1 for that, and also for a test host that crashed or was killed, for
one without memory and for a build that could not write its output, so the exit
code says nothing. The results file and the compiler's own messages do. A mutant
without a verdict ("NO RESULT") fails the gate with 2: it was neither killed nor
survived, and the run has to be repeated on a machine that is well.

Stdlib only (Python >= 3.11 for tomllib). Requires ``dotnet`` on PATH.
"""

from __future__ import annotations

import argparse
import re
import subprocess  # nosec
import sys
import tempfile
import time
import tomllib
import xml.etree.ElementTree as ET  # nosec
from dataclasses import dataclass
from pathlib import Path

MODULE_ROOT = Path(__file__).resolve().parent.parent
REPO_ROOT = MODULE_ROOT.parent.parent
SRC = MODULE_ROOT / "src" / "Provide.Uterm"
ALLOWLIST_FILE = MODULE_ROOT / "mutation_equivalents.toml"
TEST_PROJECT = MODULE_ROOT / "tests" / "Provide.Uterm.Tests" / "Provide.Uterm.Tests.csproj"

# Changing any of these can turn a killed mutant into a survivor (or excuse one)
# without touching a perimeter source file, so a --changed-only run that touches
# them must NOT narrow. Mirrors ci/stryker_gate.py and the mutation-support-file
# rule in scripts/run_mutation_gate.py.
SUPPORT_PATHS = (
    "packages/provide-uterm-csharp/mutation_equivalents.toml",
    "packages/provide-uterm-csharp/ci/mutation_gate.py",
    "packages/provide-uterm-csharp/ci/prepare_stryker_args.sh",
)

PERIMETER = (
    SRC / "Policy" / "StrictPolicyEngine.cs",
    SRC / "DeckMux" / "PresenceService.cs",
    SRC / "Colors" / "Sgr.cs",
    SRC / "Filters" / "Filters.cs",
    SRC / "Sanitizer" / "Sanitizer.cs",
    SRC / "Redaction" / "Redaction.cs",
    SRC / "Auth" / "Auth.cs",  # authorized_keys + option parse boolean ops
    SRC / "Channels" / "Channels.cs",  # hello/grant boolean negotiation arms
)

# Operator flips that exercise real branch logic. Boolean literal flips in
# C# produce too many equivalent survivors (default field inits, ternary
# arms already covered by neighbors); keep the perimeter to boolean ops.
MUTATORS: list[tuple[str, str, str]] = [
    ("and_or", r"&&", "||"),
    ("or_and", r"\|\|", "&&"),
]


# What a test fails with when the machine is in trouble, whatever the code does.
TROUBLE = re.compile(
    r"System\.(OutOfMemoryException|InsufficientMemoryException|TimeoutException|OperationCanceledException"
    r"|IO\.IOException|Net\.Sockets\.SocketException|Threading\.Tasks\.TaskCanceledException)\b"
)

# A mutant may loop for ever; the tests get this many times what they need
# without a mutation, and never less than the floor.
TIME_FACTOR = 10
TIME_FLOOR_S = 300.0


@dataclass(frozen=True)
class TestRun:
    """What the results file of one run of the tests says."""

    executed: int
    failures: tuple[str, ...]  # the first line of each failed test's message
    broken: str = ""  # why the file says nothing about the code


@dataclass(frozen=True)
class Mutant:
    path: Path
    line: int
    col: int
    mutator: str
    original: str
    replacement: str
    source: str


# Allowlist key: CONTENT, not coordinates — see the long note in
# ci/stryker_gate.py. Same reasoning, smaller allowlist: a line number is a
# property of everything above a mutant, so an unrelated edit silently moved
# every entry below it, and this file is a mutation support file, so repairing
# the numbers is itself a gate-triggering change.
#
# `code` (the stripped source line) plus the original/replacement pair the
# mutator already tracks identifies the mutation itself; `occurrence` separates
# repeats of the same flip on the same line — `a && b && c` yields two.
AllowKey = tuple[str, str, str, str, str, int]


def mutant_key(rel: str, mutant: Mutant, occurrence: int) -> AllowKey:
    line = mutant.source.splitlines()[mutant.line - 1].strip()
    return (rel, mutant.mutator, line, mutant.original, mutant.replacement, occurrence)


def occurrences(mutants: list[Mutant]) -> dict[Mutant, int]:
    """1-based index of each mutant among identical ones in the same file.

    Counted over EVERY mutant found, not just survivors, so a mutant that starts
    or stops being killed cannot renumber its neighbours.
    """
    counts: dict[tuple[Path, int, str, str, str], int] = {}
    out: dict[Mutant, int] = {}
    for mutant in sorted(mutants, key=lambda m: (str(m.path), m.line, m.col)):
        line = mutant.source.splitlines()[mutant.line - 1].strip()
        shape = (mutant.path, mutant.line, line, mutant.original, mutant.mutator)
        counts[shape] = counts.get(shape, 0) + 1
        out[mutant] = counts[shape]
    return out


def load_allowlist() -> dict[AllowKey, str]:
    if not ALLOWLIST_FILE.exists():
        return {}
    data = tomllib.loads(ALLOWLIST_FILE.read_text(encoding="utf-8"))
    out: dict[AllowKey, str] = {}
    for entry in data.get("equivalent", []):
        key: AllowKey = (
            entry["file"].replace("\\", "/"),
            entry["mutator"],
            entry["code"],
            entry["original"],
            entry["replacement"],
            int(entry.get("occurrence", 1)),
        )
        out[key] = entry["reason"]
    return out


def collect_mutants(path: Path) -> list[Mutant]:
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines(keepends=True)
    mutants: list[Mutant] = []
    # Skip SPDX / using / namespace / comment-only lines for speed.
    for i, line in enumerate(lines, start=1):
        stripped = line.strip()
        if not stripped or stripped.startswith(("//", "using ", "namespace ", "[", "#")):
            continue
        for name, pattern, repl in MUTATORS:
            for m in re.finditer(pattern, line):
                # Avoid flipping true/false inside strings roughly.
                before = line[: m.start()]
                if before.count('"') % 2 == 1:
                    continue
                mutants.append(
                    Mutant(
                        path=path,
                        line=i,
                        col=m.start() + 1,
                        mutator=name,
                        original=m.group(0),
                        replacement=repl,
                        source=text,
                    )
                )
    return mutants


def apply_mutant(m: Mutant) -> str:
    lines = m.source.splitlines(keepends=True)
    idx = m.line - 1
    line = lines[idx]
    # Replace only the occurrence at m.col
    col = m.col - 1
    end = col + len(m.original)
    if line[col:end] != m.original:
        # Fall back to first occurrence on the line.
        pos = line.find(m.original)
        if pos < 0:
            raise RuntimeError(f"cannot apply mutant {m}")
        col, end = pos, pos + len(m.original)
    lines[idx] = line[:col] + m.replacement + line[end:]
    return "".join(lines)


def build() -> tuple[int, str]:
    """Build the tests, and with them the library; the exit code and what was said."""
    cmd = ["dotnet", "build", str(TEST_PROJECT), "-c", "Release", "--nologo", "-v", "q"]
    proc = subprocess.run(cmd, cwd=MODULE_ROOT, capture_output=True, text=True, check=False)  # nosec
    return proc.returncode, proc.stdout + proc.stderr


def verdict_of_build(returncode: int, output: str, mutated: Path) -> tuple[str, str] | None:
    """A verdict if the build has failed, else None: the tests have to say.

    Only the compiler's error about the mutated file itself shows that the mutant
    is no program. Every other failure is one of the machine or of another file.
    """
    if returncode == 0:
        return None
    errors = [line.strip() for line in output.splitlines() if re.search(r"\berror\b", line)]
    where = re.compile(re.escape(str(mutated)) + r"\(\d+,\d+\): error [A-Z]+\d+:")
    if returncode > 0 and any(where.match(line) for line in errors):
        return "NO COMPILE", ""
    return "NO RESULT", f"the build ended with {returncode}: {errors[0] if errors else 'no error was printed'}"


def read_results(path: Path) -> TestRun:
    """Read the results file (TRX) of a test run."""
    try:
        root = ET.parse(path).getroot()  # noqa: S314  # nosec
    except (OSError, ET.ParseError) as error:
        return TestRun(0, (), f"no results of the tests: {error}")
    ns = {"t": root.tag.partition("}")[0].lstrip("{")}
    failures = tuple(
        (one.findtext(".//t:Message", "", ns).strip().splitlines() or ["no message"])[0]
        for one in root.findall(".//t:UnitTestResult[@outcome='Failed']", ns)
    )
    counters = root.find(".//t:Counters", ns)
    executed = int(counters.get("executed", "0")) if counters is not None else 0
    aborted = [text for one in root.findall(".//t:RunInfo/t:Text", ns) if "run was aborted" in (text := one.text or "")]
    return TestRun(executed, failures, aborted[0].splitlines()[0] if aborted else "")


def verdict_of_tests(run: TestRun, expected: int) -> tuple[str, str]:
    """The verdict on a mutant, and why there is none. ``expected`` tests run without a mutation."""
    if run.broken:
        return "NO RESULT", run.broken
    if run.executed != expected:
        return "NO RESULT", f"{run.executed} tests ran instead of {expected}"
    if not run.failures:
        return "LIVED", ""
    if all(TROUBLE.match(message) for message in run.failures):
        return "NO RESULT", f"no test failed but for the machine: {run.failures[0]}"
    return "KILLED", ""


def run_tests(limit_s: float) -> TestRun:
    """Run the focused tests of the perimeter, which have to be built."""
    filt = (
        "FullyQualifiedName~StrictPolicy|FullyQualifiedName~Policy|"
        "FullyQualifiedName~DeckMux|FullyQualifiedName~PresenceService|"
        "FullyQualifiedName~Sgr|FullyQualifiedName~AnsiColors|"
        "FullyQualifiedName~Filters|FullyQualifiedName~Sanitizer|"
        "FullyQualifiedName~Redaction|FullyQualifiedName~Auth|FullyQualifiedName~Channels"
    )
    with tempfile.TemporaryDirectory() as results:
        cmd = ["dotnet", "test", str(TEST_PROJECT), "-c", "Release", "--nologo", "-v", "q", "--no-build"]
        cmd += ["--filter", filt, "--logger", "trx;LogFileName=run.trx", "--results-directory", results]
        cmd += ["--", "xUnit.ParallelizeAssembly=false", "xUnit.MaxParallelThreads=1"]
        try:
            subprocess.run(cmd, cwd=MODULE_ROOT, capture_output=True, check=False, timeout=limit_s)  # nosec
        except subprocess.TimeoutExpired:
            return TestRun(0, (), f"the tests did not end within {limit_s:.0f} s")
        return read_results(Path(results) / "run.trx")


def unmutated() -> tuple[int, float] | None:
    """Build and test the code as it is; how many tests ran and how long, or None if that is no basis."""
    code, output = build()
    if code != 0:
        print(output[-4000:], file=sys.stderr)
        print("FAIL: dotnet build for mutation gate", file=sys.stderr)
        return None
    began = time.monotonic()
    run = run_tests(3600.0)
    if run.broken or run.failures or run.executed == 0:
        print(f"FAIL: the tests have to pass without a mutation: {run}", file=sys.stderr)
        return None
    return run.executed, time.monotonic() - began


def changed_perimeter(base_ref: str) -> tuple[Path, ...] | None:
    """Perimeter files changed since ``base_ref``.

    Returns ``None`` when the run must NOT be narrowed (a support file changed,
    so the whole perimeter has to be re-proven). An empty tuple means nothing on
    the perimeter changed and the caller can skip entirely -- which matters here
    because this gate rebuilds the test project once per mutant.
    """
    proc = subprocess.run(  # nosec
        ["git", "diff", "--name-only", base_ref],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        print(f"FAIL: git diff against {base_ref!r} failed: {proc.stderr.strip()}", file=sys.stderr)
        raise SystemExit(2)
    changed = {line for line in proc.stdout.splitlines() if line}
    if changed & set(SUPPORT_PATHS):
        return None
    return tuple(p for p in PERIMETER if p.resolve().relative_to(REPO_ROOT).as_posix() in changed)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--max-mutants", type=int, default=0, help="Cap mutants (0=all)")
    parser.add_argument(
        "--changed-only",
        action="store_true",
        help="Mutate only the perimeter files changed since --base-ref; skip entirely if none did.",
    )
    parser.add_argument(
        "--base-ref",
        default="HEAD",
        help="Git base ref used for --changed-only (default: HEAD, i.e. the working tree).",
    )
    args = parser.parse_args()

    perimeter = PERIMETER
    if args.changed_only:
        selected = changed_perimeter(args.base_ref)
        if selected is None:
            print("Mutation support file changed - running the full perimeter rather than narrowing.")
        elif not selected:
            print(f"SKIP: no perimeter file changed since {args.base_ref} - nothing to mutate.")
            return 0
        else:
            perimeter = selected
            print(f"Narrowed to {len(perimeter)} changed perimeter file(s): {', '.join(p.name for p in perimeter)}")

    allow = load_allowlist()
    all_mutants: list[Mutant] = []
    for path in perimeter:
        if not path.is_file():
            print(f"FAIL: perimeter missing {path}", file=sys.stderr)
            return 2
        all_mutants.extend(collect_mutants(path))

    # Before any truncation, so --max-mutants cannot change what a key means.
    mutant_occurrence = occurrences(all_mutants)

    if args.max_mutants > 0:
        all_mutants = all_mutants[: args.max_mutants]

    basis = unmutated()
    if basis is None:
        return 2
    expected, needed_s = basis
    limit_s = max(TIME_FLOOR_S, TIME_FACTOR * needed_s)

    print(f"C# mutation gate: {len(all_mutants)} mutants across {len(perimeter)} files, {expected} tests")
    lived: list[Mutant] = []
    without: list[tuple[Mutant, str]] = []
    killed = 0
    uncompilable = 0
    allowed = 0
    matched_allow: set[AllowKey] = set()

    for i, m in enumerate(all_mutants, start=1):
        rel = m.path.relative_to(SRC).as_posix()
        key = mutant_key(rel, m, mutant_occurrence[m])
        try:
            m.path.write_text(apply_mutant(m), encoding="utf-8")
            code, output = build()
            status, why = verdict_of_build(code, output, m.path) or verdict_of_tests(run_tests(limit_s), expected)
        finally:
            m.path.write_text(m.source, encoding="utf-8")

        if status == "KILLED":
            killed += 1
        elif status == "NO COMPILE":
            uncompilable += 1
        elif status == "NO RESULT":
            without.append((m, why))
        elif key in allow:
            allowed += 1
            matched_allow.add(key)
            status = "EQUIV"
        else:
            lived.append(m)
        print(
            f"  [{i}/{len(all_mutants)}] {status} {rel}:{m.line} {m.mutator} {m.original!r}->{m.replacement!r}",
            flush=True,
        )

    # The last mutant is still what is built. And tests that fail now without one
    # may have failed for the same reason with one.
    if unmutated() is None:
        return 2

    # On a narrowed run, allowlist entries for files outside the narrowed set were
    # never mutated, so their absence says nothing about staleness.
    mutated_names = {p.name for p in perimeter}
    for key, reason in allow.items():
        if key not in matched_allow and Path(key[0]).name in mutated_names:
            print(f"WARN: stale allowlist entry {key}: {reason}")

    print(
        f"Summary: killed={killed} uncompilable={uncompilable} allowed={allowed} lived={len(lived)} "
        f"without_result={len(without)} total={len(all_mutants)}"
    )
    if lived:
        print("LIVED mutants (not on allowlist):", file=sys.stderr)
        for m in lived:
            print(f"  {m.path.name}:{m.line} {m.mutator}", file=sys.stderr)
    if without:
        print("Mutants WITHOUT A RESULT (neither killed nor lived; run the gate again):", file=sys.stderr)
        for m, why in without:
            print(f"  {m.path.name}:{m.line} {m.mutator}: {why}", file=sys.stderr)
        return 2
    if lived:
        return 1
    if killed + allowed == 0:
        print("FAIL: zero mutants applied", file=sys.stderr)
        return 1
    print("mutation-gate PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
