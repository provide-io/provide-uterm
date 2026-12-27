#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Run every cargo-fuzz target for a bounded time and fail on the first crash.
# A smoke run, not a campaign: it proves each target builds and survives a short
# burst of mutated input. It starts from fuzz/corpus/, which is not committed and
# grows with every local run. libFuzzer prints the input of a crash, which then
# belongs in a regression test of the parser it broke.
#
# Usage: ci/fuzz_smoke.sh [seconds-per-target]

set -euo pipefail

seconds="${1:-20}"
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# cargo-fuzz defaults to x86_64 on some hosts (Apple Silicon among them), so
# the host triple is named explicitly rather than assumed.
host="$(rustc -vV | sed -n 's/^host: //p')"

targets="$(cargo +nightly fuzz list)"
if [[ -z "${targets}" ]]; then
  echo "FAIL: no fuzz targets are registered under fuzz/." >&2
  exit 1
fi

# Each target is a 200 MB binary and there are about a hundred: they are linked
# one at a time and removed once run, which a CI runner's disk needs.
built="${CARGO_TARGET_DIR:-fuzz/target}/${host}/release"

log="$(mktemp "${TMPDIR:-/tmp}/uterm-fuzz.XXXXXXXXXX")"
trap 'rm -f "${log}"' EXIT
summary=""
for target in ${targets}; do
  echo "fuzz-smoke: ${target} (${seconds}s)"
  # rss_limit bounds a target that allocates by what its input claims.
  if ! cargo +nightly fuzz run --target "${host}" "${target}" -- \
      -max_total_time="${seconds}" -rss_limit_mb=2048 -print_final_stats=1 >"${log}" 2>&1; then
    cat "${log}"
    echo "FAIL: ${target} crashed; the input is under fuzz/artifacts/${target}/." >&2
    exit 1
  fi
  runs="$(sed -n 's/^stat::number_of_executed_units: *//p' "${log}")"
  rm -rf "${built:?}/${target}" "${built}/${target}".d "${built}/deps/${target}"-*
  summary+="$(printf '%12s  %s' "${runs}" "${target}")"$'\n'
done
printf '\n%12s  %s\n%s' runs target "${summary}"
echo "fuzz-smoke: every target survived ${seconds}s."
