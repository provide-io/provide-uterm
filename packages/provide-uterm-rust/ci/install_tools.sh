#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Install the cargo subcommands `make quality-gate` needs, at pinned versions,
# plus the rustup components they depend on. Used by CI; safe to re-run locally
# (cargo skips a tool that is already installed at the requested version).
#
# Usage: ci/install_tools.sh

set -euo pipefail

rustup component add clippy rustfmt llvm-tools-preview

cargo install --locked cargo-deny --version 0.20.2
cargo install --locked cargo-audit --version 0.22.2
cargo install --locked cargo-machete --version 0.9.2
cargo install --locked cargo-llvm-cov --version 0.9.1
