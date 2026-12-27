#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Single source of truth for the static quality gate. The CI `quality` job
# (.github/workflows/ci.yml) runs this script, and developers run it locally
# to verify a branch is CI-green before pushing. It exists to close the gap
# where CI-only checks (max-LOC, SPDX headers, codegen-frames drift, event
# literals, licenses of Python and npm packages, package artifacts, performance
# smoke, CF vendor tree) were not reachable from run_all_tests.py / run_pytest_gate.py.
#
# Unlike a fail-fast sequence of separate CI steps (where the first failure
# hides every later one), this runs EVERY check and prints a per-check
# PASS/FAIL summary, then exits non-zero if any gating check failed.
#
# The two pytest suites in the CI quality job are intentionally NOT run here:
# run_all_tests.py already runs them with per-package 100% coverage. Run that
# (and run_mutation_gate.py for perimeter files) alongside this for full parity.
# The single exception is "contract-tests" below, which is not a package suite:
# it is the in-process half of tests/conformance/, whose only CI home was the
# three-language live-matrix job. See the comment at that step.
set -uo pipefail

# Always operate from the repository root so the relative paths below resolve
# regardless of the caller's working directory.
cd "$(dirname "$0")/.." || exit 2

failures=()

# Run a gating check; record (don't abort) on failure so the full picture shows.
step() {
  local name="$1"
  shift
  printf '\n=== %s ===\n' "$name"
  if "$@"; then
    printf '  PASS: %s\n' "$name"
  else
    printf '  FAIL: %s\n' "$name"
    failures+=("$name")
  fi
}

step "max-loc"            uv run python scripts/check_max_loc.py --max-lines 777 --baseline .ci/max-loc-baseline.json
step "codegen-frames"     uv run python scripts/codegen_frames.py --check
step "unicode-tables"     uv run python scripts/gen_unicode_tables.py --check
step "version-consistency" uv run python scripts/check_version_consistency.py
step "spdx-headers"       uv run python scripts/check_spdx_headers.py
step "event-literals"     uv run python scripts/check_event_literals.py
step "bare-json-ws-sends" uv run python scripts/check_bare_json_ws_sends.py
step "single-http-stack"  uv run python scripts/check_single_http_stack.py
step "removed-auth-modes" uv run python scripts/check_removed_auth_modes.py
# `tests` is the repo-root suite (conformance + the tooling tests), which this
# scope left out. CI runs no pre-commit, so those 27 files were linted by
# nothing here -- and the gate reported PASS: ruff-format over an unformatted
# file in exactly that directory, which is how the omission surfaced.
step "ruff-format"        uv run ruff format --check packages/*/src packages/*/tests scripts tests conformance/fuzz
step "ruff-check"         uv run ruff check packages/*/src packages/*/tests scripts tests conformance/fuzz
step "mypy (strict)"      ci/typecheck.sh mypy
# ty gates: ci/typecheck.sh exits non-zero on any ty diagnostic.
step "ty"                 ci/typecheck.sh ty
step "bandit"             uv run bandit -r packages/*/src/ -ll
step "xenon"              uv run xenon --max-absolute D --max-modules D --max-average A packages/provide-uterm/src/
step "vulture"            uv run vulture packages/provide-uterm/src/ packages/provide-uterm/tests/ --ignore-names "since,password,kw,exc_type,tb,interval_s"
# Ignored advisories (--ignore-vuln), the same list as in
# scripts/release_governance_check.sh where the package is in both:
# - CVE-2026-137940 (pillow): a crafted image crashes a program that divides
#   with PIL.ImageMath. Nothing here uses ImageMath, nor does Pillow itself
#   outside that module, and no release has a fix yet (13.0.0 is the newest).
#   Remove this once a fixed Pillow is out.
step "pip-audit"          uv run python -m pip_audit --local --ignore-vuln CVE-2026-137940
step "licenses"           uv run python scripts/check_licenses.py
step "npm-licenses"       uv run python ci/check_npm_licenses.py
step "performance-smoke"  uv run python scripts/run_performance_smoke.py --iterations 100000 --enforce
step "cf-vendor-tree"     bash .ci/check_cf_vendor_tree.sh
# Re-runs every port's differential generators against the CPython reference; a
# stale corpus means that port's tests are asserting old behaviour. Covered only
# the TypeScript testdata directory until the Go egress corpus was found to have
# recorded an SSRF hole as expected behaviour, unguarded by anything.
# The goldens are pinned to ONE interpreter -- the script re-execs under the
# reference version when it is not already running there -- so running them once
# per matrix cell produces four identical answers for four times the cost, and
# each non-reference cell also pays to provision a second interpreter first.
#
# In CI a dedicated step on the reference cell owns them, and this announces
# that rather than passing silently. A skip that says nothing is what let three
# corpora sit stale while `make quality-gate` was green; this one names who is
# running the check instead, and tests/scripts/test_goldens_ownership.py fails
# if that owner ever disappears from the workflow.
if [[ -n "${GOLDENS_OWNED_ELSEWHERE:-}" ]]; then
  printf '\n=== goldens ===\n'
  printf '  DELEGATED: run once by the dedicated CI step on the reference interpreter\n'
else
  step "goldens"            bash .ci/check_goldens.sh
fi
# The cross-language fuzz corpus: reproducible from its committed seed, and
# still matching what the CPython reference produces. Four ports replay it.
step "fuzz-corpus"        bash ci/check_fuzz_corpus.sh
# Wire-contract guardrails. The protocol-version triple is declared six times
# (Go and C# each declare it twice, for bridge and shell), corpora like
# builder_golden.json are committed twice, and neither duplication had anything
# holding it together.
step "protocol-drift"     uv run python scripts/check_protocol_drift.py
# Cross-language behaviour contracts. --validate-only checks the
# contract's own shape -- category cardinality, exact backend cells, truthful
# served/unsupported/unserved statuses -- without launching the native adapters,
# so it is fast enough for the static gate. The executable halves stay in the
# live-matrix and conformance jobs.
step "lifecycle-contract" uv run python scripts/run_session_lifecycle_security_scenarios.py --validate-only
step "fanout-contract"    uv run python scripts/run_fanout_security_scenarios.py --validate-only
step "tunnel-contract"    uv run python scripts/run_tunnel_security.py --validate-only
# The tests of the lifecycle and fanout validators, which assert on their behaviour and on
# their error text. They live in tests/conformance/, outside the default pytest
# testpaths, so in CI they ran only in live-matrix -- behind three cells that
# each need the go, dotnet and node toolchains. Rewording a validator message
# therefore went red twenty minutes later in a job that builds four languages,
# on a change that touched no backend. This is the one pytest invocation the
# script makes, and it earns the exception by being adjacent to the two steps
# above and effectively free: 81 tests in ~0.5s.
#
# Excluded, and still covered by live-matrix and run_all_tests.py: live/, whose
# tests boot real servers, and the two native_adapters tests, which spawn the
# go/csharp/typescript adapters. Between them they are 60 of the directory's 70
# seconds; what is left is pure in-process contract checking.
step "contract-tests"     uv run pytest -q tests/conformance/ --ignore=tests/conformance/live \
                            -m "not native_adapters" -o addopts=--import-mode=importlib
# The repo's own tooling: max-LOC, SPDX, version consistency, protocol drift,
# the goldens-ownership guard and the CI-parity runner all have tests, and
# tests/scripts/ was reachable from run_all_tests.py and from nothing in CI --
# and no CI job runs run_all_tests.py. So the suite that guards the gates was
# itself ungated, which is how the goldens-ownership guard sat unexecuted from
# the day it was written. --import-mode=importlib for the same reason
# contract-tests uses it: these files are outside the root testpaths.
step "script-tests"       uv run pytest -q tests/scripts/ -o addopts=--import-mode=importlib
step "package-artifacts"  uv run python scripts/verify_package_artifacts.py

printf '\n=== quality-checks summary ===\n'
if [ "${#failures[@]}" -eq 0 ]; then
  printf '  all checks passed\n'
  exit 0
fi
printf '  %d check(s) FAILED: %s\n' "${#failures[@]}" "${failures[*]}"
exit 1
