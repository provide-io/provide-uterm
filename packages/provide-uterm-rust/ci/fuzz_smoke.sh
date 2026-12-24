#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Run every cargo-fuzz target for a bounded time and fail on the first crash.
# A smoke run, not a campaign: it proves each target builds, starts from its
# committed seeds, and survives a short burst of mutated input.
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

for target in ${targets}; do
  echo "fuzz-smoke: ${target} (${seconds}s)"
  cargo +nightly fuzz run --target "${host}" "${target}" -- -max_total_time="${seconds}" -rss_limit_mb=2048
done
echo "fuzz-smoke: every target survived ${seconds}s."
