#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess  # nosec
import sys
import tomllib
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable

REPOSITORY_ROOT = Path(__file__).resolve().parents[1]

try:
    from scripts.mutation_change_scope import Scope
    from scripts.mutation_change_scope import change_scope as _classify_change
    from scripts.mutation_change_scope import gate_blocks as _gate_blocks
    from scripts.mutation_gate_config import (
        BAD_MUTANT_STATES,
        CI_WORKFLOW,
        DEFAULT_EQUIVALENTS_FILE,
        DEFAULT_MUTATION_ROOTS,
        EXCUSABLE_STATES,
        MUTATION_GATE_JOBS,
        MUTATION_SUPPORT_FILES,
    )
    from scripts.mutation_gate_config import (
        mutation_score as _mutation_score,
    )
    from scripts.mutation_gate_config import (
        sanitize_mutants_pyproject as _sanitize_mutants_pyproject,
    )
    from scripts.mutation_gate_config import (
        scoped_test_selection as _scoped_test_selection,
    )
    from scripts.mutation_gate_config import (
        seed_mutants_config as _seed_mutants_config,
    )
    from scripts.mutation_gate_config import (
        state_counts_from as _state_counts_from,
    )
    from scripts.mutation_gate_config import (
        undeclared_zero_mutant_paths as _undeclared_zero_mutant_paths,
    )
    from scripts.mutation_gate_config import (
        uv_mutmut_cmd as _uv_mutmut_cmd,
    )
except ModuleNotFoundError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from mutation_change_scope import Scope
    from mutation_change_scope import change_scope as _classify_change
    from mutation_change_scope import gate_blocks as _gate_blocks
    from mutation_gate_config import (  # type: ignore[no-redef]
        BAD_MUTANT_STATES,
        CI_WORKFLOW,
        DEFAULT_EQUIVALENTS_FILE,
        DEFAULT_MUTATION_ROOTS,
        EXCUSABLE_STATES,
        MUTATION_GATE_JOBS,
        MUTATION_SUPPORT_FILES,
    )
    from mutation_gate_config import (
        mutation_score as _mutation_score,
    )
    from mutation_gate_config import (
        sanitize_mutants_pyproject as _sanitize_mutants_pyproject,
    )
    from mutation_gate_config import (
        scoped_test_selection as _scoped_test_selection,
    )
    from mutation_gate_config import (
        seed_mutants_config as _seed_mutants_config,
    )
    from mutation_gate_config import (
        state_counts_from as _state_counts_from,
    )
    from mutation_gate_config import (
        undeclared_zero_mutant_paths as _undeclared_zero_mutant_paths,
    )
    from mutation_gate_config import (
        uv_mutmut_cmd as _uv_mutmut_cmd,
    )


def _half_cpu_count() -> int:
    count = os.cpu_count() or 1
    return max(1, count // 2)


def _resolve_to_mutmut_path(path: str) -> str | None:
    """Translate a git-diff path to the path mutmut uses.

    mutmut records function hits by import module name, so this repo keeps
    mutation targets on the root ``src/`` symlink tree. Git diff returns real
    package paths, so this inode-based lookup maps changed files back to the
    configured mutmut path without hard-coding package prefixes.

    Strategy: walk source_paths from the root pyproject.toml and return the
    first entry whose resolved inode matches the changed file's inode, so we
    never hard-code package prefixes.
    """
    try:
        cfg = tomllib.loads(Path("pyproject.toml").read_text(encoding="utf-8"))
        configured = cfg.get("tool", {}).get("mutmut", {}).get("source_paths", [])
    except Exception:
        return path

    try:
        target_inode = Path(path).stat().st_ino
    except OSError:
        return path

    for entry in configured:
        ep = Path(entry)
        try:
            # Direct match (file entry)
            if ep.is_file() and ep.stat().st_ino == target_inode:
                return str(entry)
            # Directory entry — walk for a matching file
            if ep.is_dir():
                for child in ep.rglob("*.py"):
                    try:
                        if child.stat().st_ino == target_inode:
                            return str(child)
                    except OSError:
                        continue
        except OSError:
            continue

    # Inode lookup failed (e.g. the configured ``src/`` symlink is not resolvable
    # in this checkout). Fall back to a PATH match against the perimeter — but
    # ONLY return a target when the changed file actually corresponds to a
    # configured ``source_paths`` entry. A changed file OUTSIDE the perimeter
    # (e.g. a connector, deliberately not in ``source_paths``) must be SKIPPED,
    # not force-mutated: mutmut has no bound test suite for it, so it yields
    # ``total=0`` and spuriously fails the gate (changed-only must never widen the
    # mutation surface beyond the full gate's perimeter).
    marker = "src/provide/uterm/"
    idx = path.find(marker)
    if idx == -1:
        return None
    suffix = path[idx:]
    for entry in configured:
        normalized = str(entry).rstrip("/")
        if suffix == normalized or suffix.startswith(normalized + "/"):
            return str(entry)
    return None


def _prepend_mutant_source_roots(env: dict[str, str], existing_pythonpath: str | None) -> None:
    root_paths = (
        "mutants/src",
        "mutants/packages/provide-uterm/src",
        "mutants/packages/provide-uterm-server/src",
        "mutants/packages/provide-uterm-platform/src",
        "mutants/packages/provide-uterm-client/src",
        "mutants/packages/provide-uterm-cloudflare/src",
    )
    for path in root_paths:
        Path(path).mkdir(parents=True, exist_ok=True)
    source_roots = [str(Path(path).resolve()) for path in root_paths]
    pythonpath_parts = [*source_roots]
    if existing_pythonpath:
        pythonpath_parts.append(existing_pythonpath)
    if pythonpath_parts:
        env["PYTHONPATH"] = os.pathsep.join(pythonpath_parts)


def _changed_paths(base_ref: str, staged_only: bool) -> list[str]:
    diff_cmd = ["git", "diff", "--name-only"]
    if staged_only:
        diff_cmd.append("--cached")
    else:
        diff_cmd.append(base_ref)
    diff_cmd.append("--")
    result = subprocess.run(diff_cmd, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        # This used to answer [] -- "nothing changed" -- which the sharded gate
        # passes. A force-push leaves `before` on a commit no fetch reaches, so
        # not knowing what changed has to fail, never read as an empty change.
        raise ChangedPathsError(
            f"`{' '.join(diff_cmd)}` failed (exit {result.returncode}): {result.stderr.strip() or 'no stderr'}"
        )
    return [line.strip() for line in result.stdout.splitlines() if line.strip()]


class ChangedPathsError(RuntimeError):
    """git could not say what changed, so no target list can be trusted."""


def _changed_python_paths(base_ref: str, staged_only: bool, roots: tuple[str, ...]) -> list[str]:
    changed: list[str] = []
    for path in _changed_paths(base_ref, staged_only):
        if not path.endswith(".py"):
            continue
        if not any(path.startswith(root) for root in roots):
            continue
        if not Path(path).exists():
            continue
        # Translate to the path mutmut actually uses (may differ via symlinks)
        resolved = _resolve_to_mutmut_path(path)
        if resolved:
            changed.append(resolved)
    return sorted(set(changed))


def _configured_mutation_tests() -> tuple[str, ...]:
    try:
        cfg = tomllib.loads((REPOSITORY_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    except Exception:
        return ()
    selection = cfg.get("tool", {}).get("mutmut", {}).get("pytest_add_cli_args_test_selection", [])
    return tuple(str(path) for path in selection if _looks_like_test_path(str(path)))


def _looks_like_test_path(value: str) -> bool:
    return value == "tests" or value.endswith("/tests") or "/tests/" in value or value.startswith("tests/")


# Printed when a support-file change makes the question perimeter-wide. With
# --emit-targets, ci/prepare_mutation_args.sh greps for this exact line and hands
# the whole perimeter to the per-target matrix instead of the changed files alone.
# Keep the literal stable: it is a contract between the two, not a log message.
FULL_PERIMETER_REQUIRED_MARKER = "MUTATION_FULL_PERIMETER_REQUIRED"

# Prefixes --emit-targets' JSON array, which ci/prepare_mutation_args.sh greps for.
TARGETS_LINE_PREFIX = "MUTATION_TARGETS="


def _git_show(spec: str) -> str | None:
    """``git show <spec>``, or None when git cannot produce it."""
    result = subprocess.run(["git", "show", spec], capture_output=True, text=True, check=False)
    if result.returncode != 0:
        return None
    return result.stdout


def _mutmut_table(text: str | None) -> dict[str, Any] | None:
    """The ``[tool.mutmut]`` table parsed out of a pyproject, or None if unreadable."""
    if text is None:
        return None
    try:
        return dict(tomllib.loads(text).get("tool", {}).get("mutmut", {}))
    except Exception:
        return None


def _mutmut_config_changed(base_ref: str, staged_only: bool) -> bool:
    """Whether this diff actually touches ``[tool.mutmut]``.

    ``pyproject.toml`` is a mutation support file because ``[tool.mutmut]``
    lives in it -- but it is also where every dependency of this project is
    declared. Matching the whole file made those indistinguishable, so a
    Dependabot floor bump forced the same perimeter-wide decision as editing
    ``source_paths``, and dispatched the 37-leg run to answer it. Six such PRs
    merged on 2026-08-31 and each one paid that cost.

    Comparing the PARSED table rather than the file text is what makes this
    safe to narrow: a change is a config change when the values mutmut reads
    differ, so reformatting or editing the per-file obstacle notes (548 lines
    of them, and the reason this table is worth documenting) correctly counts
    as no change, while any real edit still trips it.

    Fails safe. If git cannot produce either side -- shallow clone, unborn
    branch, unreadable TOML -- this answers True and the perimeter-wide
    treatment stands, because a gate that under-reports a config change is the
    failure that matters.
    """
    return _section_changed("pyproject.toml", _mutmut_table, base_ref, staged_only)


def _section_changed(
    path: str, section: Callable[[str | None], object | None], base_ref: str, staged_only: bool
) -> bool:
    """Whether *section* of *path* differs across this diff; an unreadable side counts as changed."""
    base_rev = "HEAD" if staged_only else base_ref
    before = section(_git_show(f"{base_rev}:{path}"))
    # Staged-only compares the INDEX; otherwise the working tree is what runs.
    after = section(_git_show(f":{path}") if staged_only else _read_text_or_none(REPOSITORY_ROOT / path))
    return before is None or after is None or before != after


def _read_text_or_none(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8")
    except OSError:
        return None


def _gate_config_changed(base_ref: str, staged_only: bool) -> bool:
    """Whether this diff touches the parts of ci.yml that shape the Python gate.

    ci.yml carries every other job in CI too, so the whole file counting as a
    support file would run the full perimeter for an unrelated lint change.
    Only the three gate jobs and the workflow-level keys (``on:``,
    ``permissions:`` and the like, which apply to those jobs) decide what runs
    and what passes. Fails safe in the same way as _mutmut_config_changed: an
    unreadable side counts as a change.
    """
    return _section_changed(CI_WORKFLOW, lambda text: _gate_blocks(text, MUTATION_GATE_JOBS), base_ref, staged_only)


def _changed_mutation_support_paths(
    changed_paths: list[str],
    base_ref: str = "HEAD",
    staged_only: bool = False,
) -> list[str]:
    support_files = set(MUTATION_SUPPORT_FILES)
    configured_tests = tuple(path.rstrip("/") for path in _configured_mutation_tests())
    support: list[str] = []
    for path in changed_paths:
        if path in support_files:
            # Every dependency declaration shares this file with the mutmut
            # table; only the latter makes the question perimeter-wide.
            if path == "pyproject.toml" and not _mutmut_config_changed(base_ref, staged_only):
                continue
            # Likewise ci.yml holds all of CI; only the parts shaping the gate count.
            if path == CI_WORKFLOW and not _gate_config_changed(base_ref, staged_only):
                continue
            support.append(path)
            continue
        if any(path == test_path or path.startswith(test_path + "/") for test_path in configured_tests):
            support.append(path)
    return sorted(set(support))


def _change_scope(changed_paths: list[str], base_ref: str, staged_only: bool) -> Scope:
    """Every changed path classified, and what it runs; see scripts/mutation_change_scope.py."""

    def source_target(path: str) -> str | None:
        on_roots = path.endswith(".py") and path.startswith(DEFAULT_MUTATION_ROOTS) and Path(path).exists()
        return _resolve_to_mutmut_path(path) if on_roots else None

    return _classify_change(
        changed_paths,
        is_support=lambda path: bool(_changed_mutation_support_paths([path], base_ref, staged_only)),
        source_target=source_target,
    )


def _mutation_environment() -> dict[str, str]:
    """The environment mutmut runs under, with its own uv project environment.

    ``uv run --python 3.11`` REBUILDS the project environment at that version,
    and uv's default project environment is ``.venv``. So running this gate on a
    checkout whose ``.venv`` is 3.14 silently repointed it at 3.11 and left it
    there. Nothing said so, and everything run afterwards -- pytest above all --
    then answered for an interpreter the developer had not chosen. That cost a
    confusing "the server suite fails" on 2026-08-14 that was a tunnel test
    hanging on 3.11, nothing to do with the change under test.

    Pointing uv at a dedicated directory keeps the gate's interpreter entirely
    out of the working checkout. An explicit UV_PROJECT_ENVIRONMENT is honoured
    if the caller already set one.
    """
    env = dict(os.environ)
    env.setdefault("UV_PROJECT_ENVIRONMENT", str(Path(".venv-mutmut").resolve()))
    return env


def _results_per_mutant(python_version: str | None, env: dict[str, str]) -> list[tuple[str, str]]:
    """Return ``(mutant_name, state)`` for every mutant from ``mutmut results``."""
    cmd = _uv_mutmut_cmd(python_version, "results", "--all", "true")
    completed = subprocess.run(cmd, capture_output=True, text=True, check=False, env=env)  # nosec
    if completed.returncode != 0:
        raise RuntimeError(f"failed to read mutmut results ({completed.returncode})")
    mutants: list[tuple[str, str]] = []
    for raw in completed.stdout.splitlines():
        line = raw.strip()
        if not line or ":" not in line:
            continue
        name, state = line.rsplit(":", 1)
        mutants.append((name.strip(), state.strip()))
    return mutants


def _load_equivalent_allowlist(path: str | Path = DEFAULT_EQUIVALENTS_FILE) -> dict[str, str]:
    """Load the documented equivalent-mutant allowlist (``mutant id -> reason``).

    Each ``[[equivalent]]`` entry MUST carry a non-empty ``mutant`` id (exactly as
    ``mutmut results`` prints it) and a ``reason`` justifying why the mutation is
    behaviorally equivalent and therefore unkillable. A missing file yields an
    empty allowlist (no exclusions — identical to the historical strict gate).
    """
    file_path = Path(path)
    if not file_path.exists():
        return {}
    data = tomllib.loads(file_path.read_text(encoding="utf-8"))
    allowlist: dict[str, str] = {}
    for entry in data.get("equivalent", []):
        mutant = entry.get("mutant")
        reason = entry.get("reason")
        if not mutant or not reason:
            raise RuntimeError(f"equivalent-mutant entry needs non-empty 'mutant' and 'reason': {entry!r}")
        allowlist[mutant] = reason
    return allowlist


def _apply_equivalent_allowlist(
    mutants: list[tuple[str, str]], allowlist: dict[str, str]
) -> tuple[list[tuple[str, str]], list[str], list[str]]:
    """Partition mutants against the equivalent-mutant allowlist.

    Returns ``(effective, excused, stale)``:
      - ``effective``: mutants that still count toward the gate (allowlisted
        survivors/suspicious removed from the denominator).
      - ``excused``: allowlisted mutant ids that genuinely survived this run.
      - ``stale``: allowlisted ids that did NOT match a surviving mutant this run
        (killed since, or renumbered by a source edit) — reported so the
        allowlist stays honest. A renumbered equivalent simply reappears as a new
        unexcused survivor and fails the gate, so stale entries never weaken it.
    """
    excused: list[str] = []
    effective: list[tuple[str, str]] = []
    for name, state in mutants:
        if name in allowlist and state in EXCUSABLE_STATES:
            excused.append(name)
        else:
            effective.append((name, state))
    stale = sorted(set(allowlist) - set(excused))
    return effective, excused, stale


def _promote_proven_kills(effective: list[tuple[str, str]], killed_previously: set[str]) -> list[tuple[str, str]]:
    """Restore kills an earlier attempt proved and this attempt only timed out on.

    A ``killed`` is positive evidence: a test ran on that mutant and failed. A
    ``timeout`` is the opposite -- mutmut gave up before any test reached a
    verdict -- so it is the absence of an answer, not an answer of "survived".
    Retries exist because timeouts are flaky, and reading only the last attempt
    threw away what the retry was run to learn: two attempts of the same
    control_channel.py run reported different timeout sets, each killing a
    mutant the other did not.

    mutmut orders a mutant's covering tests by measured duration, fastest first
    (mutmut/__main__.py). At microsecond scale that ordering is noise, so for a
    mutant whose covering set contains a test that spins, whether the killing
    test runs before the spinning one is a coin flip per attempt.

    Only ``timeout`` is promoted. A ``survived`` means a test ran to completion
    and passed, which is a real verdict and contradicts the earlier kill -- that
    is test flakiness and must stay visible, not be papered over.
    """
    if not killed_previously:
        return effective
    promoted = [
        (name, "killed") if state == "timeout" and name in killed_previously else (name, state)
        for name, state in effective
    ]
    carried = sorted(
        name
        for (name, state), (_, was) in zip(promoted, effective, strict=True)
        if state == "killed" and was == "timeout"
    )
    if carried:
        print(f"carried forward {len(carried)} kill(s) proven by an earlier attempt (timed out in this one):")
        for name in carried:
            print(f"  {name}")
    return promoted


def _collect_stats(
    python_version: str | None,
    env: dict[str, str],
    equivalents: dict[str, str],
    killed_previously: set[str] | None = None,
) -> tuple[list[tuple[str, str]], dict[str, int]]:
    """Read ``mutmut results``, apply the equivalent allowlist, and tally stats.

    Returns ``(effective, last_stats)``: the per-mutant ``(name, state)`` list still
    counting toward the gate (allowlisted equivalents removed), and the summary dict.
    """
    per_mutant = _results_per_mutant(python_version, env)
    effective, excused, stale = _apply_equivalent_allowlist(per_mutant, equivalents)
    # Only warn about stale entries whose module was actually mutated this run.
    # On a --changed-only / --paths run the allowlist legitimately carries
    # entries for out-of-scope files (other perimeter modules); those are not
    # stale, just unexercised — warning on them spammed every scoped CI run.
    in_scope = {name.rsplit(".x", 1)[0] for name, _ in per_mutant}
    for name in stale:
        if name.rsplit(".x", 1)[0] in in_scope:
            print(f"WARNING: stale equivalent-allowlist entry (no surviving mutant matched): {name}")
    if excused:
        print(f"excused {len(excused)} documented-equivalent mutant(s) via {DEFAULT_EQUIVALENTS_FILE}")
    effective = _promote_proven_kills(effective, killed_previously or set())
    state_counts = _state_counts_from(effective)
    total = sum(state_counts.values())
    killed = int(state_counts.get("killed", 0))
    score = (killed / total * 100.0) if total > 0 else 0.0
    last_stats = {
        "total": total,
        "killed": killed,
        "survived": int(state_counts.get("survived", 0)),
        "suspicious": int(state_counts.get("suspicious", 0)),
        "timeout": int(state_counts.get("timeout", 0)),
        "skipped": int(state_counts.get("skipped", 0)),
        "not_checked": int(state_counts.get("not checked", 0)),
        "bad_total": sum(int(state_counts.get(state, 0)) for state in BAD_MUTANT_STATES),
    }
    print(f"mutation_score={score:.2f}")
    print(json.dumps(state_counts, indent=2, sort_keys=True))
    # Surface WHICH mutants survived so a failure is actionable straight from the
    # log (essential for connector.py, which only runs under Linux CI — it
    # fork-hangs on macOS, so the survivors can't be enumerated locally).
    bad = sorted(name for name, state in effective if state in BAD_MUTANT_STATES)
    if bad:
        print(f"surviving mutants ({len(bad)}):")
        for name in bad:
            print(f"  {name}")
    return effective, last_stats


def run_mutation_gate(
    python_version: str | None,
    max_children: int,
    retries: int,
    min_mutation_score: float,
    source_paths: list[str] | None = None,
    allow_empty: bool = False,
) -> dict[str, int]:
    attempts = retries + 1
    last_stats: dict[str, int] = {}
    # Mutants some attempt has already proven killable. See _promote_proven_kills.
    killed_previously: set[str] = set()
    mutation_env = _mutation_environment()
    existing_pythonpath = mutation_env.get("PYTHONPATH")
    _prepend_mutant_source_roots(mutation_env, existing_pythonpath)
    equivalents = _load_equivalent_allowlist()
    test_selection = _scoped_test_selection(source_paths)

    # mutmut reads source_paths from the ROOT pyproject.toml (not mutants/).
    # When --changed-only narrows the targets, rewrite the root config temporarily.
    root_pyproject = Path("pyproject.toml")
    root_original = root_pyproject.read_text(encoding="utf-8") if root_pyproject.exists() else None

    for attempt in range(1, attempts + 1):
        mutants_dir = Path("mutants")
        if mutants_dir.exists():
            shutil.rmtree(mutants_dir)
        _seed_mutants_config(source_paths=source_paths, test_selection=test_selection)
        _prepend_mutant_source_roots(mutation_env, existing_pythonpath)

        # mutmut reads config from the root pyproject.toml. Normalize it for
        # mutation runs (strip incompatible pytest args and optionally narrow paths).
        if root_original is not None:
            _sanitize_mutants_pyproject(
                root_pyproject,
                source_paths=source_paths,
                test_selection=test_selection,
                strip_workspace=False,
            )

        children = max_children if attempt == 1 else 1
        print(f"Running mutation attempt {attempt}/{attempts} with max-children={children}")

        # mutmut returns 0 = all killed, 1 = survivors exist, 2+ = error.
        # Survivors are expected (equivalent mutants); only fail on real errors.
        cmd = _uv_mutmut_cmd(python_version, "run", "--max-children", str(children))
        print("+", " ".join(cmd))
        # `mutmut results` reads source_paths from the root pyproject too, so it
        # has to be asked while the narrowed config is still in place. Restoring
        # first made it report on the DEFAULT perimeter instead of the files just
        # mutated, which answers "no results" -- indistinguishable from a file
        # with no mutable surface. A --paths run over router_impl.py that mutmut
        # itself tallied as 976 mutants with 456 survivors was read back as
        # total=0 and passed as "no mutable surface".
        try:
            mutmut_result = subprocess.run(cmd, check=False, env=mutation_env)
            if mutmut_result.returncode > 1:
                raise RuntimeError(f"mutmut crashed (exit {mutmut_result.returncode})")
            effective, last_stats = _collect_stats(python_version, mutation_env, equivalents, killed_previously)
            killed_previously |= {name for name, state in effective if state == "killed"}
        finally:
            # Restore root pyproject.toml (even on error so we never leave it modified)
            if root_original is not None:
                root_pyproject.write_text(root_original, encoding="utf-8")

        # An explicitly-narrowed target (--paths / --changed-only) with zero mutants
        # is a file with no mutable surface (a Pydantic model, a re-export shim,
        # decorated-only dispatch, constant patterns) — legitimately clean, not a
        # config break. The total>0 guard only matters for the full pyproject
        # perimeter (where total==0 would mean source_paths is misconfigured).
        if allow_empty and last_stats["total"] == 0 and last_stats["bad_total"] == 0:
            undeclared = _undeclared_zero_mutant_paths(source_paths)
            if undeclared:
                raise RuntimeError(
                    "mutation gate: target(s) produced 0 mutants but are not declared in "
                    f"KNOWN_ZERO_MUTANT_PATHS: {undeclared}. A perimeter file that generates no "
                    "mutants enforces nothing while its leg reports success. If that is correct, "
                    "add it there with the reason; if it is a surprise, check for a decorated "
                    "class -- mutmut skips those wholesale, methods included."
                )
            print("mutation gate ok: explicitly-targeted file(s) have no mutable surface (0 mutants)")
            return last_stats

        score = _mutation_score(last_stats)
        if last_stats["total"] > 0 and score >= min_mutation_score and last_stats["bad_total"] == 0:
            return last_stats
        if attempt < attempts:
            print("Mutation gate not clean; retrying in single-worker mode.")

    score = _mutation_score(last_stats)
    raise RuntimeError(
        "mutation gate failed: "
        f"score={score:.2f} min_required={min_mutation_score:.2f} "
        f"stats={json.dumps(last_stats, sort_keys=True)}"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Run strict mutmut gate with retries.")
    parser.add_argument("--python-version", default="3.11", help="Python version passed to `uv run --python`.")
    parser.add_argument(
        "--max-children",
        type=int,
        default=None,
        help="Initial mutmut worker count (defaults to half CPU count).",
    )
    parser.add_argument("--retries", type=int, default=1, help="Number of retries after initial failure.")
    parser.add_argument(
        "--min-mutation-score",
        type=float,
        default=100.0,
        help="Minimum mutation score required to pass (killed/total * 100).",
    )
    parser.add_argument(
        "--changed-only",
        action="store_true",
        help="Mutate only changed Python files under configured mutation roots.",
    )
    parser.add_argument(
        "--base-ref",
        default="HEAD",
        help="Git base ref used for --changed-only (default: HEAD).",
    )
    parser.add_argument(
        "--staged-only",
        action="store_true",
        help="With --changed-only, consider only staged changes.",
    )
    parser.add_argument(
        "--paths",
        default=None,
        help=(
            "Comma-separated explicit subset of [tool.mutmut].source_paths to mutate "
            "(format matches source_paths, e.g. 'src/provide/uterm/auth.py'). Used to "
            "chunk a full-perimeter run into small, stable batches — a single mutmut run "
            "over the whole perimeter trips the fork-loop child-reaping crash at scale. "
            "Mutually exclusive with --changed-only."
        ),
    )
    parser.add_argument(
        "--emit-targets",
        action="store_true",
        help=f"With --changed-only, print the targets as {TARGETS_LINE_PREFIX}<json> and exit without mutmut.",
    )
    args = parser.parse_args()
    # In CI stdout is a pipe, which Python block-buffers: the 2026-10-18
    # polling_service.py leg printed "Running mutation attempt 1/1" only after
    # mutmut's whole run. A replaced stdout (a test capture) may lack reconfigure.
    reconfigure = getattr(sys.stdout, "reconfigure", None)
    if reconfigure is not None:
        reconfigure(line_buffering=True)
    if args.emit_targets and not args.changed_only:
        parser.error("--emit-targets needs --changed-only: it reports what a change touched")
    half_cpus = _half_cpu_count()
    requested_children = args.max_children if args.max_children is not None else half_cpus
    max_children = min(max(1, requested_children), half_cpus)

    source_paths: list[str] | None = None
    changed_support_paths: list[str] = []
    if args.changed_only:
        try:
            source_paths = _changed_python_paths(args.base_ref, args.staged_only, DEFAULT_MUTATION_ROOTS)
            changed = _changed_paths(args.base_ref, args.staged_only)
        except ChangedPathsError as exc:
            # No targets line is printed, so ci/prepare_mutation_args.sh fails
            # the step rather than reading the silence as an empty list.
            print(f"mutation gate: FAIL -- cannot tell what changed against {args.base_ref}: {exc}")
            return 1
        # Asked regardless of whether source also changed. This used to sit under
        # `if not source_paths:`, so a commit touching BOTH a perimeter source
        # file and the tooling ran the scoped gate on the source file and never
        # asked the perimeter question at all -- the tooling moved and nothing
        # re-checked the rest of the perimeter. That is exactly backwards: a support
        # change invalidates prior results for every perimeter file, and whether
        # some unrelated source file rode along in the same commit says nothing
        # about that. Caught on 491a4c67, which changed this very file plus
        # control_channel.py and dispatched nothing.
        scope = _change_scope(changed, args.base_ref, args.staged_only)
        source_paths = sorted(set(source_paths) | set(scope.targets))
        for path, reason in scope.full:
            print(f"whole perimeter for {path}: {reason}")
        changed_support_paths = sorted({path for path, _reason in scope.full})
        if changed_support_paths:
            # With source changes present, the scoped run below is still worth
            # doing -- it is the fast answer for the file in hand -- so print the
            # marker (ci/prepare_mutation_args.sh widens the CI matrix to the
            # whole perimeter on it) and carry on rather than returning. Only a
            # support-ONLY change returns early, because there is nothing else
            # for this invocation to run.
            print(
                "mutation gate full-perimeter trigger: changed mutation allowlist/config/tests: "
                f"{changed_support_paths}"
            )
            print(FULL_PERIMETER_REQUIRED_MARKER)
        if args.emit_targets:
            print(f"{TARGETS_LINE_PREFIX}{json.dumps(source_paths, separators=(',', ':'))}")
            return 0
        if not source_paths:
            if changed_support_paths:
                # A support-file change is a perimeter-wide question: the tooling
                # moved, so nothing about the previous result carries over. It is
                # NOT answerable in one invocation. mutmut has to be given the
                # perimeter files one at a time (a single run over all of them
                # trips the fork-loop child-reaping crash), so answering it here
                # means one sequential run per perimeter file -- hours, and in CI
                # never a verdict, only a timeout.
                #
                # So this says what it cannot answer and leaves it to what can: in
                # CI, ci/prepare_mutation_args.sh reads the marker above and gives
                # the per-target matrix the whole perimeter, one job per file.
                # Locally, run the files you care about with --paths.
                print("no changed source mutants: the full perimeter has to be run per target (--paths)")
                return 0
            print("mutation gate skipped: no changed Python files under mutation roots")
            return 0
        print(f"mutation gate targets ({len(source_paths)}): {source_paths}")
    elif args.paths:
        source_paths = [p.strip() for p in args.paths.split(",") if p.strip()]
        if not source_paths:
            print("mutation gate skipped: --paths resolved to an empty set")
            return 0
        print(f"mutation gate targets ({len(source_paths)}): {source_paths}")

    try:
        run_mutation_gate(
            args.python_version,
            max_children,
            args.retries,
            args.min_mutation_score,
            source_paths=source_paths,
            # An explicitly-narrowed target set (--paths / --changed-only) may
            # legitimately contain only no-mutable-surface files → 0 mutants is OK.
            allow_empty=source_paths is not None,
        )
    except RuntimeError as exc:
        print(str(exc))
        return 1
    return 0


if __name__ == "__main__":
    from dev_token_isolation import isolate_dev_token

    isolate_dev_token()
    raise SystemExit(main())
