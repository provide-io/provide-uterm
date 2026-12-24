#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Mutation gate for the Rust port: cargo-mutants over the security and
# wire-format perimeter listed in .cargo/mutants.toml. A surviving or
# timed-out mutant fails the gate (cargo-mutants exits non-zero for both);
# a genuinely equivalent mutant is excused only by an explained
# `exclude_re` entry in that file.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
cargo mutants --no-shuffle --timeout-multiplier 5 "$@"
