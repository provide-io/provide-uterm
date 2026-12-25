#!/usr/bin/env bash
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# The Cloudflare Worker in TypeScript, in a workerd of this machine: its own
# scenarios, the shared session-lifecycle contract, and the end-to-end tests
# that the Worker in Python has. Nothing is deployed and nobody signs in.
#
# Usage: bash ci/typescript_worker.sh   (or `make typescript-worker`)

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${REPO_ROOT}"

E2E_PACKAGE=packages/provide-uterm-cloudflare

# Tests of the Python Worker's that nothing served over plain HTTP can pass, or
# that ask for what this Worker does not do on purpose. By the names that pytest
# has for them, from the root of that package.
NOT_RUN=(
  # They show the worker's token over wss:// only, and are refused without it.
  "tests/test_e2e_sse_webhooks.py::test_do_sse_delivers_snapshot_after_worker_sends"
  "tests/test_e2e_sse_webhooks.py::test_do_sse_ids_match_seq"
  "tests/test_e2e_sse_webhooks.py::test_do_sse_after_seq_filters_old_events"
  "tests/test_e2e_sse_webhooks.py::test_do_sse_and_webhooks_same_session_full_flow"
  # They take the state of the hijack, which either Worker sends after its
  # greeting, for the answer to what they say next.
  "tests/test_e2e_ws.py::test_resume_after_disconnect"
  "tests/test_e2e_ws.py::test_resume_token_is_one_time_use"
  # It hijacks a session in the open mode: T3 in docs/cloudflare-divergence-matrix.md.
  "tests/test_e2e_full_stack.py::test_hosted_runtime_hijack_cycle"
  # They want an event loop that nobody has made since Python 3.12.
  "tests/test_e2e_recording.py::test_recording_entries_after_worker_snapshots"
  "tests/test_e2e_recording.py::test_recording_entries_event_filter"
  "tests/test_e2e_recording.py::test_recording_entries_limit"
  "tests/test_e2e_recording.py::test_status_item_shows_recording_available"
)

echo "=== scenarios ==="
npm run test:workerd --workspace=packages/provide-uterm-ts

echo "=== shared contract ==="
uv run --no-sync python scripts/run_session_lifecycle_security_scenarios.py --backend cloudflare_typescript

echo "=== end-to-end tests of the Python Worker ==="
node packages/provide-uterm-ts/src/testing/workerd/with-worker.ts \
  uv run --no-sync pytest -q --no-cov -m "e2e and not playwright" "${NOT_RUN[@]/#/--deselect=}" "${E2E_PACKAGE}/tests"
