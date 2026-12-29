# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later

# Quality gate for the Rust port. `make quality-gate` is everything CI runs,
# runnable locally -- the same philosophy as ci/quality_checks.sh and the Go
# and C# port Makefiles.

CARGO ?= cargo
# Line-coverage floor enforced by `make cover`. Raised as modules land; never
# lowered to make a red gate green.
COVER_THRESHOLD ?= 96
# Seconds each fuzz target runs under `make fuzz-smoke`.
FUZZ_SECONDS ?= 20
# Arguments for ci/mutation_gate.py.
GATE_ARGS ?=

.PHONY: fmt fmt-check lint test doc cover deny audit machete fuzz-smoke \
        mutation-gate build-binaries build-live-driver build-server \
        package-check quality-gate

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

# Lint levels live in Cargo.toml ([lints]); -D warnings promotes the rest.
lint:
	$(CARGO) clippy --all-targets --all-features -- -D warnings

test:
	$(CARGO) test --all-features

# Broken intra-doc links and undocumented public items fail the gate.
doc:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --no-deps --all-features

# src/vnc/gen is protobuf code written by a generator: most of it is the parts
# of each message this crate never calls, and it is not ours to test.
cover:
	$(CARGO) llvm-cov --all-features --ignore-filename-regex 'src/vnc/gen/' --fail-under-lines $(COVER_THRESHOLD)

# Advisories, licenses, banned and unknown sources (deny.toml).
deny:
	$(CARGO) deny check

audit:
	$(CARGO) audit --deny warnings

# Declared-but-unused dependencies.
machete:
	$(CARGO) machete

# Short libFuzzer run of every target under fuzz/ (needs nightly).
fuzz-smoke:
	bash ci/fuzz_smoke.sh $(FUZZ_SECONDS)

# cargo-mutants over the security/wire perimeter (ci/mutation_gate.sh). Kept
# out of quality-gate for the same reason as the Go and C# mutation gates:
# it rebuilds per mutant. GATE_ARGS="--changed-only --base-ref REF" tests only
# the lines changed since REF; --file GLOB one part of the perimeter.
mutation-gate:
	bash ci/mutation_gate.sh $(GATE_ARGS)

build-binaries:
	$(CARGO) build --release --bins

# Just the live conformance driver, where the harness looks for it
# (conformance/live/harness/registry.py).
build-live-driver:
	$(CARGO) build --release --locked --bin uterm-live-driver

# Just the `uterm` command, where the browser suites look for the server
# (packages/provide-uterm/tests/playwright/backend_server.py).
build-server:
	$(CARGO) build --release --locked --bin uterm

# Package the crate and build it from the packaged sources, as a publish would,
# without uploading anything.
package-check:
	$(CARGO) publish --dry-run

quality-gate: fmt-check lint test doc cover deny audit machete
