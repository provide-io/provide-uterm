# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later

# Quality gate for the Go port. `make quality-gate` mirrors the Python-side
# ci/quality_checks.sh philosophy: everything CI runs, runnable locally.

GO ?= go
# Use the same tool in local and hosted gates. An explicit override still
# supports developers with a preinstalled binary or an offline tool cache.
GOLANGCI_LINT ?= $(GO) run github.com/golangci/golangci-lint/v2/cmd/golangci-lint@v2.16.0

# golangci-lint's cache defaults to one user-level directory shared by every
# checkout on the machine, and its entries are keyed on package content rather
# than on path. Two worktrees at the same commit therefore collide: whichever
# runs first stores issues carrying ITS absolute file paths, and the second is
# served those issues verbatim. That stays invisible until the first checkout
# is deleted. Then the nolint and generated-file processors cannot reopen the
# source they are meant to filter against, log "Can't process results by ...
# processor", and pass the issue through UNFILTERED -- so every //nolint in the
# module leaks at once. Reproduced deterministically: 34 phantom issues,
# errcheck and staticcheck, against a tree that lints clean on its own cache.
#
# The failure is worse than a false alarm, because it is not stable in one
# direction: `make lint` starts depending on what else has been checked out
# lately, which is how three SA4023 hits appeared once in the Go gate and were
# gone on re-run. Giving each checkout its own cache makes the collision
# impossible. Go tooling skips dot-directories so ./... is unaffected, it is
# .gitignore'd, and a removed worktree takes its cache with it.
GO_MK_DIR := $(dir $(abspath $(lastword $(MAKEFILE_LIST))))
export GOLANGCI_LINT_CACHE := $(GO_MK_DIR).golangci-cache

# 100.0: every statement in the cover profile (cmd/, vnc/gen/ and benchmarks/
# filtered, see cover) is executed. The arms once written off as "needs fault
# injection" -- syscall, socket, crypto/rand and json.Marshal failures -- are
# either reached through a package-level seam that defaults to the real call
# (filepath.Abs, term.MakeRaw, net.Listen, os.Hostname, the sqlite driver, ...)
# or were deleted as provably unreachable (rand.Read cannot return an error
# since Go 1.24; Marshal of a fixed string map cannot fail). A new uncovered
# line fails the gate: cover it, or delete it if it cannot run.
COVER_THRESHOLD ?= 100.0

# Driver for the mutation gate (stdlib-only Python >= 3.11; tomllib + json).
PYTHON ?= python3

.PHONY: diagnostics-check fmt fmt-check vet lint test race cover vuln quality-gate build-binaries build-server interop-test mutation-gate

fmt:
	gofmt -w .

fmt-check:
	@out=$$(gofmt -l .) || exit 1; if [ -n "$$out" ]; then echo "gofmt needed on:"; echo "$$out"; exit 1; fi

vet:
	$(GO) vet ./...

lint:
	$(GOLANGCI_LINT) run --max-issues-per-linter=0 --max-same-issues=0 ./...

# -count=1 runs the tests even if nothing changed that Go knows of. Its cache of
# results looks only at files in this module, and the corpora are in another
# package: a new row that fails would still read "ok (cached)".
test:
	$(GO) test -count=1 ./...

# Fast subset for local iteration. The full race and coverage runs include
# these same tests via ./... and remain mandatory.
diagnostics-check:
	$(GO) test -race -count=1 -run '^Test(LifecycleLeaks|Flight|HeartbeatCadenceAndCancellation|HeartbeatDefersLeaseExpiry|ApprovalDeadlineOnHubClock|ReconnectBackoffAndStop|SettleTickFailureCancelsHeartbeat)' . ./bridge ./hub ./server

race:
	$(GO) test -race -count=1 ./...

# Cover libraries only. Denominator filters:
#   - cmd/ mains and demo programs (validated by build-binaries / manual demos)
#   - benchmarks/ harnesses. The same class as cmd/: a main package a developer
#     runs by hand to get a number, not library code anything depends on.
#     Holding it to a statement cap would mean writing tests that assert a
#     benchmark printed something, which measures nothing and prices every new
#     benchmark at the cost of fake tests. It is still compiled, vetted and
#     linted by the steps above, so it cannot rot unnoticed.
#   - vnc/gen/ protoc output (vendored litevirt VNC stubs). Not hand-written, so
#     a statement cap on it measures the generator, not this repo. `go test
#     ./...` also attributes no coverage to a package with no test files of its
#     own, so these lines would read 0% however hard the callers exercise them —
#     and they are exercised, over a real gRPC connection, by server's
#     TestGUIAttach* against a live fake LiteVirt server.
cover:
	@rm -f coverage.raw coverage.out
	@$(GO) test -count=1 -coverprofile=coverage.raw -covermode=atomic ./...
	@test -s coverage.raw || { echo "cover: empty coverage.raw"; exit 1; }
	@awk 'NR == 1 || !/\/cmd\/|\/vnc\/gen\/|\/benchmarks\//' coverage.raw > coverage.out
	@awk -v minimum="$(COVER_THRESHOLD)" -f ci/coverage.awk coverage.out

vuln:
	$(GO) run golang.org/x/vuln/cmd/govulncheck@v1.11.0 ./...

# Builds all 3 shipped binaries into a throwaway dir so a cmd/ build break
# fails this step by name instead of hiding inside quality-gate's coverage run.
build-binaries:
	@mkdir -p bin
	$(GO) build -o bin/uterm ./cmd/uterm
	$(GO) build -o bin/uterm-mcp ./cmd/uterm-mcp
	$(GO) build -o bin/uterm-manager ./cmd/uterm-manager
	@echo "all 3 binaries built"

# Just the `uterm` command, where the browser suites look for the server
# (packages/provide-uterm/tests/playwright/backend_server.py).
build-server:
	@mkdir -p bin
	$(GO) build -o bin/uterm ./cmd/uterm

quality-gate: fmt-check vet lint race cover
	@echo "go quality gate passed"

# Live Go↔Python runtime interop proof. Kept SEPARATE from quality-gate (and
# from race/cover) on purpose: it starts a real Python `uterm server` via
# `uv run`, so it needs a Python toolchain + synced deps that the rest of the
# Go gate deliberately does not. It skips gracefully when uv is absent, but the
# gate must never depend on Python being present.
interop-test:
	$(GO) test ./interop/... -run TestLivePythonInterop -count=1 -v

# Mutation gate for a SMALL perimeter of already-~100%-covered pure-function
# packages (sanitizer, colors, filters, lineeditor). Kept SEPARATE from
# quality-gate: mutation testing recompiles+reruns the test binary once per
# covered mutant, so it is minutes-slow versus seconds for `go test`, and it
# needs `python3` to drive gremlins + enforce the equivalent-mutant allowlist.
# Enforces killed==100% minus the documented equivalents in
# mutation_equivalents.toml. gremlins is fetched via `go run` (no go.mod entry).
# It copies this whole directory once per CPU and closes none of the files it
# opens, so the lint cache's thousands made it run out of them and panic with
# "error, this is temporary". The cache goes first; the next lint rebuilds it.
mutation-gate:
	@rm -rf $(GOLANGCI_LINT_CACHE)
	$(PYTHON) ci/mutation_gate.py
