#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation gate for the Rust port: cargo-mutants over the security and
# wire-format perimeter listed in .cargo/mutants.toml. A surviving or timed-out
# mutant fails unless mutation_equivalents.toml excuses it (mutation_gate.py).
#
# Usage: ci/mutation_gate.sh [mutation_gate.py arguments]
#
# With no arguments it tests the whole perimeter, except in CI
# (GITHUB_EVENT_NAME set), where that is too long for one job: a push or pull
# request is held to what it changed, and any other run takes one of
# ROTATION shards, a different one each day, so that what no diff shows -- a
# deleted test, an edited allowlist -- is found within that many days.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

ROTATION=14

args=("$@")
zero_sha="0000000000000000000000000000000000000000"
if (( $# == 0 )) && [[ -n "${GITHUB_EVENT_NAME:-}" ]]; then
  args=(--shard "$(( $(date -u +%s) / 86400 % ROTATION ))/${ROTATION}")
  if [[ "${GITHUB_EVENT_NAME}" == pull_request ]]; then
    args=(--changed-only --base-ref "origin/${GITHUB_BASE_REF}")
  elif [[ "${GITHUB_EVENT_NAME}" == push && "${GITHUB_EVENT_BEFORE:-${zero_sha}}" != "${zero_sha}" ]]; then
    args=(--changed-only --base-ref "${GITHUB_EVENT_BEFORE}")
  fi
fi
exec python3 ci/mutation_gate.py ${args[@]+"${args[@]}"}
