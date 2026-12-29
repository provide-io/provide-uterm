#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Install the cargo subcommands the gates need, at pinned versions, plus the
# rustup components they depend on. Used by CI; safe to re-run locally (cargo
# skips a tool that is already installed at the requested version).
#
# Usage: ci/install_tools.sh             what `make quality-gate` needs
#        ci/install_tools.sh mutation    what `make mutation-gate` needs
#        ci/install_tools.sh fuzz        what `make fuzz-smoke` needs

set -euo pipefail

case "${1:-quality}" in
  quality)
    rustup component add clippy rustfmt llvm-tools-preview
    cargo install --locked cargo-deny --version 0.20.2
    cargo install --locked cargo-audit --version 0.22.2
    cargo install --locked cargo-machete --version 0.9.2
    cargo install --locked cargo-llvm-cov --version 0.9.1
    ;;
  mutation)
    cargo install --locked cargo-mutants --version 27.1.0
    ;;
  fuzz)
    rustup toolchain install nightly --profile minimal
    cargo install --locked cargo-fuzz --version 0.13.2
    ;;
  *)
    echo "usage: $0 [quality|mutation|fuzz]" >&2
    exit 2
    ;;
esac
