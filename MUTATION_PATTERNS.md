<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Mutation Testing Patterns

This repo enforces **mutation testing** with [`mutmut`](https://mutmut.readthedocs.io/)
on a curated perimeter of security- and correctness-critical files. The gate
verifies that the test suite *kills* introduced mutations — i.e. that a test
actually fails when a mutated copy of the source changes behavior. A passing
line/branch-coverage number only proves a line was *executed*; mutation testing
proves it was *asserted on*.

- **Runner:** `scripts/run_mutation_gate.py`
- **Config:** `[tool.mutmut]` in the root `pyproject.toml`
- **Required score:** **100%** kill rate on the perimeter (`--min-mutation-score`
  defaults to `100.0`), with **zero** mutants in any bad state.
- **CI invocation:** `ci/prepare_mutation_args.sh` asks
  `scripts/run_mutation_gate.py --changed-only --emit-targets` which perimeter
  files a PR actually touched, and `ci.yml` runs one job per file through
  `.github/workflows/mutation-shards.yml` (`--paths <file>`), the same per-target
  job `mutation-full.yml` uses. A mutation support-file change widens the list
  to the whole perimeter, on the PR itself. Every changed path is classified,
  deny by default (`scripts/mutation_change_scope.py`): a perimeter source runs
  its own target, a path on a short commented allowlist (the other-language
  ports, prose, other workflows) adds nothing, and anything else -- tests,
  conftests, test data, off-perimeter source, dependency changes -- runs the
  whole perimeter. Narrowing tests and helpers to the targets they reach is a
  planned follow-up. The `mutation-gate` check is the verdict over all of
  those jobs.

---

## How the perimeter is chosen

The perimeter is the explicit `source_paths` list in `[tool.mutmut]`. It is
**not** the whole tree — running mutmut everywhere would take hours and most
mutations on glue code are low-value. We enumerate only the files where a
silently-wrong mutation would be dangerous or expensive:

- **Security surfaces:** `auth.py`, tunnel `token_hash.py` (constant-time
  compare), tunnel `intercept.py` (header denylist + gating), server
  `routes/`, `webhooks.py`, `registry.py`, `config_schema.py`,
  `app/factory.py`, manager `process.py` / `config.py`.
- **State machines & boundary arithmetic:** `bridge/coordinator.py`
  (HijackCoordinator lease state machine), server `bridge/models.py`
  (`HijackLease.expire` boundary), the refactor-#16 hub services
  (`bridge/hub/{registry,limiter,lease,router,connection,presence,store,polling_service}.py`).
- **Wire format / single source of truth:** `bridge/schemas.py` (Pydantic
  frame models — the one place wire frames are defined), `bridge/contracts.py`
  (protocol-version negotiation), the control-channel codec/builders/patterns,
  detection `detector.py` / `engine.py`, `io.py`, `recording.py`,
  PTY `connector.py`, deckmux `_service.py`.

Two pieces of plumbing make the cross-package list work:

1. **Path prefixes.** Core (`provide-uterm`) contributes to the root `src/`
   namespace-merge tree, so its entries use the short `src/provide/uterm/...`
   form. Files in *other* packages do not appear there, so their entries use
   the full `packages/<pkg>/src/provide/uterm/...` prefix.
2. **Test-selection binding.** Each perimeter source needs its covering test
   suites listed in `pytest_add_cli_args_test_selection`; otherwise mutmut finds the mutants but binds
   them to zero tests and reports every one as `no_tests`. `also_copy` lists
   the source + test trees that must be copied into `mutants/` alongside the
   mutated source so imports resolve and discovery finds the suites.

When you add a file to `source_paths`, you almost always also add its test
suite(s) to `pytest_add_cli_args_test_selection` and the containing tree to `also_copy`.

---

## Running the gate

```bash
# Full perimeter (slow — runs the entire source_paths list):
uv run python scripts/run_mutation_gate.py --min-mutation-score 100

# Only files changed vs HEAD that fall under a mutation root (what CI runs):
uv run python scripts/run_mutation_gate.py --min-mutation-score 100 --changed-only

# Only staged changes (useful in a pre-push check):
uv run python scripts/run_mutation_gate.py --min-mutation-score 100 --changed-only --staged-only

# Compare against a different base ref (e.g. the PR base):
uv run python scripts/run_mutation_gate.py --min-mutation-score 100 --changed-only --base-ref origin/main
```

`--changed-only` computes the changed `.py` files under `DEFAULT_MUTATION_ROOTS`
(in `run_mutation_gate.py`), maps each one back to the path mutmut actually uses
(an inode-based lookup that follows the root `src/` symlink tree), temporarily
rewrites `source_paths` in the root `pyproject.toml` to just those files,
runs mutmut, then restores the original config. If no changed file falls under a
mutation root, the gate **skips with exit 0** — a clean no-op.

The runner retries once in single-worker mode if the first parallel pass isn't
clean, to absorb flaky parallelism, then fails loudly with the stats if still
not 100%.

---

## Pass / fail accounting

`mutmut` classifies each mutant. The gate is clean only when the score is
`>= min_mutation_score` (100% by default) **and** `bad_total == 0`.

- **`killed`** — a test failed on the mutant. This is what we want.
- **`BAD_MUTANT_STATES`** (each must be zero): `not checked`, `survived`,
  `suspicious`, `timeout`, `skipped`. Any of these on a perimeter file fails
  the gate.
- **`BAD_STAT_KEYS`** (from the legacy stats path): `segfault`, `suspicious`,
  `no_tests`, `check_was_interrupted_by_user`. `no_tests` almost always means a
  `source_paths` entry has no matching `pytest_add_cli_args_test_selection` entry.

A **survivor** means a mutation changed behavior and *no test noticed* — your
tests under-specify that code. A `no_tests` mutant means the perimeter file
isn't wired to any test suite. Fix survivors by adding an assertion that pins
the exact behavior the mutation breaks; fix `no_tests` by adding the suite to
`pytest_add_cli_args_test_selection` (+ tree to `also_copy`).

---

## Common kill patterns

The `*_mutmut.py` test modules (e.g. `tests/test_auth_mutmut.py`,
`tests/test_io_mutmut.py`, `tests/detection/test_detector_detect_mutmut.py`,
`tests/terminal/test_control_channel_mutmut.py`) are surgical suites written
specifically to kill mutmut survivors. They share recurring techniques:

- **Assert on exact diagnostic/return shapes, not just truthiness.** mutmut
  loves to mutate dict keys, `reason=` strings, and accumulator contents.
  Assert `diag.regex_matched_but_failed[0]["reason"] == "negative_match"`, not
  just `assert diag.match is None`.
- **Pin both sides of every boundary.** For `>=` / `>` / off-by-one arithmetic
  (lease expiry, rate-limiter windows), test the value *at* the boundary and
  *one step past* it, so swapping the operator or `+1`/`-1` is observable.
- **Pin both branches of every conditional.** A negative-match short-circuit,
  an `expect_cursor_at_end` check, an early `return` — each needs a test that
  exercises the true path and one that exercises the false path.
- **Assert constant-time/security invariants behaviorally.** For
  `token_hash.py`, assert that compare returns `False` for a wrong token and
  `True` for the right one, and that the hashing is deterministic — so mutating
  the comparison or the digest is caught.
- **Assert string/operator constants.** Mutating `"+"` → `"-"`, `and` → `or`,
  or a literal string is caught only if a test depends on the exact output.
- **For log lines, assert the logger call — not `caplog`.** Telemetry filters
  below INFO, so a DEBUG record never reaches the capture fixture and an
  assertion built on it passes vacuously. `monkeypatch.setattr(mod, "logger",
  MagicMock())` and assert the whole call; that also pins the format string,
  which substring checks cannot. `in` and `pytest.raises(match=...)` (a regex
  *search*) both still pass against mutmut's `"XXfooXX"` sentinel wrapping —
  use equality, or `rf"(?<!\w){re.escape(phrase)}(?!\w)"` when the rendered
  line carries surrounding telemetry fields.
- **Side effects nobody returns still need assertions.** A function whose
  failure path only logs, increments a counter and mutates state returns the
  same value either way, so every one of those is unasserted by default. Mock
  the counter and assert `add.assert_called_once_with(1, {...})`; assert the
  state change, not just that the call did not raise.
- **Truncation bounds need input longer than the bound.** `str(e)[:200]` →
  `[:201]` is only observable with an error of at least 201 characters.
- **`gather(return_exceptions=True)` vs a sequential `except Exception` differ
  only on `BaseException`.** That is the discriminator for a "one item is
  special-cased" branch. Use a custom `BaseException` subclass — pytest treats
  a real `KeyboardInterrupt` as a request to abandon the session.
- **A "cleared" state reads identically to a `None` read.** When re-reading
  state after a removal, the natural scenario (the removed thing *was* the
  state) produces exactly the frame that reading each field as `None` produces.
  Pin the case where the state **survives** the removal, or the whole re-read
  is unenforced.

When adding a perimeter file, run the gate once, read the survivor list, and
write one targeted assertion per survivor rather than broad "exercise" tests.

---

## Adding a file to the perimeter — checklist

1. Add the source path to `source_paths` (short `src/...` form for core,
   full `packages/.../src/...` form otherwise).
2. Add its covering test suite(s) to `pytest_add_cli_args_test_selection`.
3. **If the file belongs to a scoped group, add those suites to that group's
   tuple in `scripts/mutation_gate_config.py` too** (`BRIDGE_HUB_MUTATION_TESTS`,
   `PROCESS_MANAGER_MUTATION_TESTS`). `scoped_test_selection()` returns the
   group tuple whenever the target set is a subset of the group's source paths,
   and a changed-only run — which is what CI runs — then uses *only* that
   tuple. A suite wired into `pyproject.toml` alone is silently dropped and its
   mutants come back as phantom survivors. Check the collected-item count: a
   few hundred items is the scoped selection, several thousand is the fallback.
4. Add the containing source + test tree(s) to `also_copy`.
5. Run `uv run python scripts/run_mutation_gate.py --min-mutation-score 100` (or `--changed-only` while
   iterating) and drive survivors to zero. `--paths` takes the same form as
   `source_paths`; passing a repo-relative `packages/...` path where the entry
   is `src/...` misses `scoped_test_selection` and measures against the wrong
   suite.
6. Keep the inline comments in `[tool.mutmut]` accurate — they explain *why*
   each entry is on the perimeter.
