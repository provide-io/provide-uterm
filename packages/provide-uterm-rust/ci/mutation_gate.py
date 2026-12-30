#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Mutation gate for the Rust port: every perimeter mutant is killed or excused.

Runs cargo-mutants over the perimeter in .cargo/mutants.toml and holds it to the
other ports' bar: a mutant that survives or times out fails the gate unless
mutation_equivalents.toml says why no test could tell it from the original.

cargo-mutants' own ``exclude_re`` is not used for that. It matches a name with
line and column numbers in it, and one pattern can quietly cover several mutants
of a function; the allowlist keys on content and names exactly one.

What makes a rebuild per mutant affordable is ``--cfg mutation_slice``: see
src/lib.rs and ci/mutation_slice/. The perimeter is run in three parts, each with
as much of the crate as it needs: the files under CORE, those under SERVER, and
the hub and authentication between them. The property tests run from one fixed seed,
so that whether a mutant is killed does not change from run to run.

Usage::

    ci/mutation_gate.sh [--changed-only --base-ref REF] [--shard K/N]
                        [--file GLOB ...] [--jobs N] [--iterate]

``--changed-only`` tests only the mutants on lines changed since REF. An excused
mutant that no longer survives is reported, not failed. ``--iterate`` is for
writing tests: it leaves out what earlier runs already caught. Stdlib only.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Any

CRATE = Path(__file__).resolve().parent.parent
REPO_ROOT = CRATE.parent.parent
ALLOWLIST_FILE = CRATE / "mutation_equivalents.toml"
CONFIG = CRATE / ".cargo" / "mutants.toml"

#: The part of the perimeter built with ``--cfg mutation_core`` as well.
CORE = (
    "audit",
    "auth",
    "controlchannel",
    "deckmux",
    "frames",
    "patterns",
    "policy",
    "processgroup",
    "redaction",
    "sanitizer",
)
#: Server tests use the full library, including the hosted CLI and connectors.
SERVER = ("server",)
#: Files of other modules that only the server builds.
SERVER_FILES = ("src/audit/chain.rs", "src/audit/torn.rs")
PARTS = ("core", "hub", "server")
#: The tests that part runs: the unit tests of the hub, which it also builds,
#: are of no use to it.
SERVER_TESTS = ("audit::chain::", "audit::torn::", "server::", "server_suites::")

#: Property-test cases per property, and the seed they start from.
PROPTEST_CASES = "32"
PROPTEST_SEED = "20260812"
#: Tests run at once: enough that a few which hang do not keep the rest from
#: running, whatever the machine.
TEST_THREADS = "32"
#: Seconds a mutant's tests may run; the unmutated slice takes two or three.
TEST_TIMEOUT = 60
#: cargo-mutants exits 0 when all were caught, 2 for a survivor, 3 for a
#: timeout. Anything else means that the run itself failed.
SCORED_EXITS = frozenset({0, 2, 3})

#: A test that failed. One mutant can fail some tests and hang others, and it
#: was caught by the first however long the second took.
FAILED_TEST = re.compile(rb"^test .* FAILED$", re.MULTILINE)

# file, function, source line, replaced text, replacement, occurrence
AllowKey = tuple[str, str, str, str, str, int]


def span_text(lines: list[str], span: dict[str, Any]) -> str:
    """The source text a mutant replaces (1-based, end-exclusive columns)."""
    start, end = span["start"], span["end"]
    picked = lines[start["line"] - 1 : end["line"]]
    picked[-1] = picked[-1][: end["column"] - 1]
    picked[0] = picked[0][start["column"] - 1 :]
    return "\n".join(picked)


def content_keys(mutants: list[dict[str, Any]]) -> dict[str, AllowKey]:
    """Map every mutant's name to its content key.

    ``occurrence`` counts over every mutant of the perimeter, so killing one
    does not renumber its neighbours.
    """
    sources: dict[str, list[str]] = {}
    counts: dict[tuple[str, str, str, str, str], int] = {}
    keys: dict[str, AllowKey] = {}
    for mutant in mutants:
        path, span = mutant["file"], mutant["span"]
        if path not in sources:
            sources[path] = (CRATE / path).read_text(encoding="utf-8").split("\n")
        lines = sources[path]
        shape = (
            path,
            (mutant.get("function") or {}).get("function_name", ""),
            lines[span["start"]["line"] - 1].strip(),
            # A whole-body replacement is told apart by its function; the body
            # is not repeated in the allowlist.
            "<body>" if mutant["genre"] == "FnValue" else span_text(lines, span),
            mutant["replacement"],
        )
        counts[shape] = counts.get(shape, 0) + 1
        keys[mutant["name"]] = (*shape, counts[shape])
    return keys


def load_allowlist() -> dict[AllowKey, bool]:
    """The excused mutants, and whether each is excused only for hanging."""
    allowed: dict[AllowKey, bool] = {}
    if not ALLOWLIST_FILE.exists():
        return allowed
    for entry in tomllib.loads(ALLOWLIST_FILE.read_text(encoding="utf-8")).get("equivalent", []):
        key = (
            entry["file"],
            entry["function"],
            entry["code"],
            entry["original"],
            entry["replacement"],
            int(entry.get("occurrence", 1)),
        )
        if not entry["reason"].strip() or key in allowed:
            raise SystemExit(f"mutation gate: an entry without a reason, or a repeated one: {key}")
        allowed[key] = bool(entry.get("hangs", False))
    return allowed


def part_of(path: str) -> str:
    """The part a source file, or a glob under src/, belongs to."""
    if path in SERVER_FILES:
        return "server"
    module = path.split("/")[1].removesuffix(".rs")
    if module in CORE:
        return "core"
    return "server" if module in SERVER else "hub"


def write_config(path: Path, globs: list[str]) -> list[str]:
    """A cargo-mutants configuration of these globs, as arguments."""
    path.write_text(f"examine_globs = {json.dumps(globs)}\n", encoding="utf-8")
    return ["--config", str(path)]


def list_mutants(selection: list[str]) -> list[dict[str, Any]]:
    """The mutants cargo-mutants would test."""
    command = ["cargo", "mutants", "--list", "--json", *selection]
    done = subprocess.run(command, cwd=CRATE, check=True, capture_output=True, text=True)
    return json.loads(done.stdout) if done.stdout.strip() else []


def gate_environment(scratch: Path, part: str) -> dict[str, str]:
    """The environment of a run: isolated, and laid out so fixtures resolve.

    cargo-mutants copies the crate into TMPDIR, and the tests read corpora of the
    other ports by paths relative to the crate, so TMPDIR stands in for
    ``packages/`` with a link to each of them. HOME is empty so that no test can
    reach the user's own files.
    """
    packages = scratch / "packages"
    home = scratch / "home"
    packages.mkdir()
    home.mkdir()
    for entry in REPO_ROOT.iterdir():
        if entry.name != "packages":
            (scratch / entry.name).symlink_to(entry)
    for entry in CRATE.parent.iterdir():
        if entry != CRATE:
            (packages / entry.name).symlink_to(entry)
    user_home = Path.home()
    env = dict(os.environ)
    env.pop("CARGO_TARGET_DIR", None)
    env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    env.update(
        CARGO_HOME=env.get("CARGO_HOME", str(user_home / ".cargo")),
        RUSTUP_HOME=env.get("RUSTUP_HOME", str(user_home / ".rustup")),
        CARGO_INCREMENTAL="0",
        CARGO_PROFILE_DEV_DEBUG="0",
        RUSTFLAGS={
            "core": "--cfg mutation_slice --cfg mutation_core",
            "hub": "--cfg mutation_slice",
            "server": "--cfg mutation_server",
        }[part],
        PROPTEST_CASES=PROPTEST_CASES,
        PROPTEST_RNG_SEED=PROPTEST_SEED,
        RUST_TEST_THREADS=TEST_THREADS,
        TMPDIR=str(packages),
        HOME=str(home),
        XDG_CACHE_HOME=str(home / "cache"),
        XDG_CONFIG_HOME=str(home / "config"),
        XDG_DATA_HOME=str(home / "data"),
        XDG_STATE_HOME=str(home / "state"),
        UTERM_DEV_TOKEN_PATH=str(home / "dev_token"),
    )
    return env


def output(part: str) -> Path:
    """Where the report of one part of the perimeter goes."""
    return CRATE / f"mutants.out.{part}"


def run_mutants(selection: list[str], jobs: int, part: str) -> None:
    """Run cargo-mutants over the selection, leaving its report in output()."""
    command = ["cargo", "mutants", "--jobs", str(jobs), "--cap-lints=true", "--no-shuffle"]
    command += ["--timeout", str(TEST_TIMEOUT), "--output", str(output(part)), "--cargo-arg=--lib", *selection]
    if part == "server":
        command += ["--", "--", *SERVER_TESTS]
    # Short, because a Unix socket path has to fit under it.
    with tempfile.TemporaryDirectory(prefix="umut", ignore_cleanup_errors=True) as scratch:
        done = subprocess.run(command, cwd=CRATE, check=False, env=gate_environment(Path(scratch), part))
    if done.returncode not in SCORED_EXITS:
        raise SystemExit(f"mutation gate: cargo mutants failed (exit {done.returncode})")


def score(keys: dict[str, AllowKey], expected: set[str] | None = None) -> int:
    """Judge complete reports against the allowlist, including when rescoring."""
    allowed = load_allowlist()
    outcomes: list[dict[str, Any]] = []
    seen: set[str] = set()
    for part in PARTS:
        if expected is not None and not any(part_of(keys[name][0]) == part for name in expected):
            continue
        report = output(part) / "mutants.out"
        if not report.exists():
            continue
        manifest = report / "mutants.json"
        results = report / "outcomes.json"
        if not manifest.is_file() or not results.is_file():
            print(f"FAIL: incomplete mutation report for {part}")
            return 1
        selected = [entry["name"] for entry in json.loads(manifest.read_text(encoding="utf-8"))]
        found = json.loads(results.read_text(encoding="utf-8"))["outcomes"]
        if sum(row["scenario"] == "Baseline" for row in found) != 1:
            print(f"FAIL: missing or duplicate baseline for {part}")
            return 1
        names = []
        for outcome in found:
            if outcome["scenario"] == "Baseline":
                if outcome["summary"] != "Success":
                    print(f"FAIL: unsuccessful baseline for {part}")
                    return 1
                continue
            name = outcome["scenario"]["Mutant"]["name"]
            if name in seen or name not in keys:
                print(f"FAIL: unexpected or duplicate mutant: {name}")
                return 1
            seen.add(name)
            names.append(name)
            log = (report / outcome["log_path"]).read_bytes()
            if re.search(rb"signal: 9(?:,|\b)|\bSIGKILL:", log):
                print(f"FAIL: process killed during mutation: {name}")
                return 1
            if outcome["summary"] == "Timeout" and FAILED_TEST.search(log):
                outcome["summary"] = "CaughtMutant"
            if outcome["summary"] not in {"CaughtMutant", "Unviable", "MissedMutant", "Timeout"}:
                print(f"FAIL: unexpected outcome for {name}")
                return 1
            outcomes.append(outcome)
        if sorted(names) != sorted(selected):
            print(f"FAIL: results for {part} do not match its selected mutants")
            return 1
    if not seen or (expected is not None and seen != expected):
        print("FAIL: missing or unexpected mutation results")
        return 1
    tally: dict[str, dict[str, int]] = {}
    unexcused: list[str] = []
    stale: list[str] = []
    for outcome in outcomes:
        name = outcome["scenario"]["Mutant"]["name"]
        summary = outcome["summary"]
        key = keys[name]
        if summary in {"MissedMutant", "Timeout"}:
            if key in allowed and (summary == "Timeout" or not allowed[key]):
                summary = "Excused"
            else:
                unexcused.append(f"{name} [{summary}]")
        elif key in allowed:
            stale.append(name)
        row = tally.setdefault(key[0], {})
        row[summary] = row.get(summary, 0) + 1
    known = set(keys.values())
    files = {key[0] for key in known}
    stale += [f"{k[0]} {k[1]}: {k[2]!r} (no such mutant)" for k in allowed if k[0] in files and k not in known]

    for path, row in sorted(tally.items()):
        print(f"  {path}: " + ", ".join(f"{count} {summary}" for summary, count in sorted(row.items())))
    if stale:
        print(f"\nExcused, but not surviving ({len(stale)}); prune them:")
        print("\n".join(f"  - {item}" for item in stale))
    if unexcused:
        print(f"\nFAIL: {len(unexcused)} mutant(s) neither killed by a test nor excused:")
        print("\n".join(f"  - {item}" for item in unexcused))
        return 1
    print("\nrust mutation gate passed")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--changed-only", action="store_true", help="only mutants on lines changed since --base-ref")
    parser.add_argument("--base-ref", default="origin/main")
    parser.add_argument("--shard", help="run one shard, as K/N")
    parser.add_argument("--file", action="append", default=[], help="only these globs, in place of the perimeter")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--iterate", action="store_true", help="only what the runs before did not catch")
    parser.add_argument("--score-only", action="store_true", help="judge the last run again")
    args = parser.parse_args()

    perimeter_globs = tomllib.loads(CONFIG.read_text(encoding="utf-8"))["examine_globs"]
    globs = args.file or perimeter_globs
    with tempfile.TemporaryDirectory(prefix="umutall") as scratch:
        # The runs that --iterate goes on from may have been of the perimeter.
        # No glob at all would mean every file.
        known = [*perimeter_globs, *args.file]
        perimeter = list_mutants(write_config(Path(scratch) / "mutants.toml", known)) if known else []
    if not perimeter:
        raise SystemExit("mutation gate: the perimeter is empty")
    keys = content_keys(perimeter)
    if args.score_only:
        return score(keys)

    if not args.iterate:
        for part in PARTS:
            shutil.rmtree(output(part), ignore_errors=True)
    tested: set[str] = set()
    with tempfile.TemporaryDirectory(prefix="umutsel") as scratch:
        extra: list[str] = []
        if args.changed_only:
            diff = Path(scratch) / "changed.diff"
            command = ["git", "diff", "--relative", f"{args.base_ref}...HEAD", "--", "src"]
            diff.write_bytes(subprocess.run(command, cwd=CRATE, check=True, capture_output=True).stdout)
            extra += ["--in-diff", str(diff)]
        if args.shard:
            extra += ["--shard", args.shard]
        if args.iterate:
            extra.append("--iterate")
        for part in PARTS:
            chosen = [glob for glob in globs if part_of(glob) == part]
            selection = [*write_config(Path(scratch) / "mutants.toml", chosen), *extra]
            mutants = list_mutants(selection) if chosen else []
            if mutants:
                run_mutants(selection, args.jobs, part)
            tested.update(mutant["name"] for mutant in mutants)
    if not tested:
        print("mutation gate skipped: nothing in the perimeter was selected")
        return 0
    return score(keys, tested)


if __name__ == "__main__":
    sys.exit(main())
