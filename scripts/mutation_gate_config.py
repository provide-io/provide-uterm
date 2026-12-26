#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

from __future__ import annotations

import re
import shutil
from pathlib import Path
from typing import Final

BAD_MUTANT_STATES: Final[tuple[str, ...]] = (
    "not checked",
    "survived",
    "suspicious",
    "timeout",
    "skipped",
)

# Mutant states a documented-equivalent allowlist entry may excuse. Only ever
# applied to a mutant that is ALSO allowlisted (see _apply_equivalent_allowlist),
# i.e. one with a written, proven equivalence reason. A non-allowlisted mutant
# in any of these states still fails the gate.
EXCUSABLE_STATES: Final[tuple[str, ...]] = (
    "survived",
    "suspicious",
    "timeout",
)

# Allowlist of documented equivalent mutants (mutant id -> justification),
# excluded from the killed==N denominator so a file with genuinely-unkillable
# equivalent mutants can still be enforced. See _load_equivalent_allowlist.
DEFAULT_EQUIVALENTS_FILE: Final[str] = "mutation_equivalents.toml"

CONFIG_FILES: Final[tuple[str, ...]] = (
    "pyproject.toml",
    ".pytest.ini",
    "pytest.ini",
)
MUTMUT_INCOMPATIBLE_PYTEST_ARGS: Final[tuple[str, ...]] = (
    "--randomly-dont-reorganize",
    "-x",
)
DEFAULT_MUTATION_ROOTS: Final[tuple[str, ...]] = (
    "packages/provide-uterm/src/provide/uterm/",
    "packages/provide-uterm-platform/src/provide/uterm/pty/",
    "packages/provide-uterm-platform/src/provide/uterm/manager/",
    "packages/provide-uterm-server/src/provide/uterm/",
    "src/provide/uterm/",
)
#: Files that define what the gate runs or how its verdict is reached. A change
#: to any of them invalidates every earlier result, so it widens the run to the
#: whole perimeter. The CI side belongs here as much as the scripts: the
#: per-target command lives in mutation-shards.yml, and a PR that only edited it
#: (dropping --min-mutation-score 100, say) used to change no target and pass
#: with nothing run. tests/scripts/test_mutation_gate_scope.py checks that
#: every file the gate's command path reaches is listed.
#:
#: Two entries are shared with unrelated content and only count as support
#: when the part the gate reads changed: pyproject.toml ([tool.mutmut]) and
#: ci.yml (the MUTATION_GATE_JOBS below and its workflow-level keys). See
#: run_mutation_gate._changed_mutation_support_paths. The rest of them is still
#: classified by scripts/mutation_change_scope.py: a dependency change in
#: pyproject.toml runs the whole perimeter anyway, and an edit to another
#: ci.yml job runs nothing.
MUTATION_SUPPORT_FILES: Final[tuple[str, ...]] = (
    DEFAULT_EQUIVALENTS_FILE,
    "pyproject.toml",
    # The root conftest orders kill suites first under MUTANT_UNDER_TEST and
    # sets no_proxy on Darwin, so it shapes every target's result.
    "conftest.py",
    # Loaded by path from the root conftest and packages/provide-uterm/conftest.py
    # in every test run, so it is part of the pytest bootstrap too.
    "hypothesis_profiles.py",
    # Loaded by path from every conftest: it moves the dev token of a test run.
    "scripts/dev_token_isolation.py",
    # And from those of the server, core and platform: it refuses a second event loop.
    "scripts/one_loop_per_app.py",
    ".github/workflows/ci.yml",
    ".github/workflows/mutation-shards.yml",
    "ci/prepare_mutation_args.sh",
    "ci/mutation_full_matrix.py",
    "ci/mutation_gate_verdict.sh",
    "scripts/run_mutation_gate.py",
    "scripts/mutation_gate_config.py",
    "scripts/mutation_change_scope.py",
)
#: The ci.yml jobs that make up the Python gate: the target list, the per-target
#: shards (their retries and skip condition) and the verdict.
MUTATION_GATE_JOBS: Final[tuple[str, ...]] = ("mutation-targets", "mutation-shards", "mutation-gate")
CI_WORKFLOW: Final[str] = ".github/workflows/ci.yml"

PROCESS_MANAGER_SOURCE_PATHS: Final[frozenset[str]] = frozenset(
    {
        "src/provide/uterm/manager/process_impl.py",
        "src/provide/uterm/manager/process_impl_spawn.py",
    }
)

PROCESS_MANAGER_MUTATION_TESTS: Final[tuple[str, ...]] = (
    "packages/provide-uterm-platform/tests/manager/manager/test_process_mutation_killing.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_mutation_killing_2.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_mutation_killing_3.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_mutation_killing_4.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_impl_survivors.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part01.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part02.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part03.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part04.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part05.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part06.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part07.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part08.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part09.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_additional.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_extra.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_worker_token_scope.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_process_authority.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_coverage_process.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_coverage_process_windows.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_coverage_monitor.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_ext_policy.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_agent_ops_mutation_killing.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_agent_ops_mutation_killing_2.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_coverage_gaps.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_agent_limit.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_cancelled_batch.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_end_of_the_fleet.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_every_process_is_known.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_manager_stops.py",
    "packages/provide-uterm-platform/tests/manager/manager/test_second_life.py",
)

# Which suites judge a file that is covered whole by its own: logging in through
# an SSH gateway, what a browser is still to be sent, and how deep JSON from
# outside may nest. One mutant then takes a second instead of ten.
OWN_SUITES: Final[dict[str, tuple[str, ...]]] = {
    "src/provide/uterm/server/config_schema_gateway.py": (
        "packages/provide-uterm-server/tests/server/test_gateway_config.py",
    ),
    "src/provide/uterm/server/gateway_pass.py": ("packages/provide-uterm-server/tests/server/test_gateway_pass.py",),
    "src/provide/uterm/server/ssh_key_text.py": ("packages/provide-uterm-server/tests/server/test_ssh_key_text.py",),
    "src/provide/uterm/server/ssh_keys.py": (
        "packages/provide-uterm-server/tests/server/test_ssh_keys.py",
        "packages/provide-uterm-server/tests/server/test_ssh_keys_routes.py",
        "packages/provide-uterm-server/tests/server/test_gateway_login.py",
    ),
    "src/provide/uterm/server/gateway_login.py": (
        "packages/provide-uterm-server/tests/server/test_gateway_login.py",
        "packages/provide-uterm-server/tests/server/test_ssh_keys_routes.py",
    ),
    "src/provide/uterm/server/app/gateways.py": (
        "packages/provide-uterm-server/tests/server/test_gateway_config.py",
        "packages/provide-uterm-server/tests/server/test_gateway_login.py",
        "packages/provide-uterm-server/tests/server/test_ssh_keys_routes.py",
    ),
    "src/provide/uterm/server/withdrawal.py": ("packages/provide-uterm-server/tests/server/test_withdrawal.py",),
    "src/provide/uterm/server/withdrawal_judge.py": (
        "packages/provide-uterm-server/tests/server/test_withdrawal_judge.py",
    ),
    "src/provide/uterm/server/app/open_doors.py": ("packages/provide-uterm-server/tests/server/test_open_doors.py",),
    "src/provide/uterm/server/bridge/routes/lease_end.py": (
        "packages/provide-uterm-server/tests/server/test_withdrawn_leases.py",
        "packages/provide-uterm-server/tests/bridge/test_rest_hijack_release_mutation_killing.py",
    ),
    "src/provide/uterm/server/authorization_webhook.py": (
        "packages/provide-uterm-server/tests/server/test_authorization_webhook.py",
        "packages/provide-uterm-server/tests/server/test_auth_part2.py",
        "packages/provide-uterm-server/tests/server/test_app_governance.py",
        "packages/provide-uterm-server/tests/server/test_webhook_browser_role_signature.py",
        "packages/provide-uterm-server/tests/server/test_webhook_egress.py",
        "packages/provide-uterm-server/tests/server/test_webhook_extensions.py",
    ),
    "src/provide/uterm/server/routes/gateway.py": ("packages/provide-uterm-server/tests/server/test_gateway_login.py",),
    "src/provide/uterm/server/routes/ssh_keys.py": (
        "packages/provide-uterm-server/tests/server/test_ssh_keys_routes.py",
        "packages/provide-uterm-server/tests/server/test_ssh_keys_page.py",
        "packages/provide-uterm-server/tests/server/test_gateway_login.py",
    ),
    "src/provide/uterm/gateway/key_files.py": ("packages/provide-uterm-server/tests/gateway/test_key_files.py",),
    "src/provide/uterm/gateway/server_client.py": (
        "packages/provide-uterm-server/tests/gateway/test_server_client.py",
        "packages/provide-uterm-server/tests/gateway/test_ssh_login.py",
    ),
    "src/provide/uterm/gateway/ssh_server.py": ("packages/provide-uterm-server/tests/gateway/test_ssh_login.py",),
    "src/provide/uterm/server/bridge/browser_outbox.py": (
        "packages/provide-uterm-server/tests/bridge/test_browser_outbox.py",
    ),
    "src/provide/uterm/server/bridge/hub/connection.py": (
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_browser_disconnect.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_worker_admission.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_hijack_clearing.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_iter2.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_ratelimit_force.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_register_browser.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_worker_lifecycle.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_connection_kill_worker_state.py",
        "packages/provide-uterm-server/tests/bridge/test_connections_coverage.py",
        "packages/provide-uterm-server/tests/bridge/test_connections_fixes.py",
        "packages/provide-uterm-server/tests/bridge/test_connections_fixes_2.py",
        "packages/provide-uterm-server/tests/bridge/test_worker_arrivals.py",
        "packages/provide-uterm-server/tests/bridge/test_browser_quota_leak_m5.py",
    ),
    "src/provide/uterm/server/bridge/hub/router_impl.py": (
        "packages/provide-uterm-server/tests/bridge/hub/test_router.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_impl_commit_drop_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_impl_commit_store_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_impl_event_ring_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_impl_lifecycle_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_impl_ownership_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_impl_reads_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_redact_texts_kill.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_behavioral_kill.py",
        "packages/provide-uterm-server/tests/bridge/test_heuristics.py",
        "packages/provide-uterm-server/tests/server/test_event_output_policy.py",
    ),
    "src/provide/uterm/server/bridge/hub/startup_backlog.py": (
        "packages/provide-uterm-server/tests/bridge/hub/test_startup_broadcast_window.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_startup_window_redaction.py",
        "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_startup_kill.py",
    ),
    "src/provide/uterm/server/bridge/routes/departure.py": (
        "packages/provide-uterm-server/tests/bridge/test_departure.py",
    ),
    "src/provide/uterm/json_nesting.py": ("packages/provide-uterm/tests/test_json_nesting.py",),
    "src/provide/uterm/server/json_bodies.py": (
        "packages/provide-uterm-server/tests/server/test_json_nesting_doors.py",
    ),
    "src/provide/uterm/server/body_limit.py": ("packages/provide-uterm-server/tests/server/test_body_limit.py",),
}
OWN_SUITES_MUTATION_TESTS: Final[tuple[str, ...]] = tuple(
    dict.fromkeys(suite for suites in OWN_SUITES.values() for suite in suites)
)

BRIDGE_COORDINATOR_SOURCE_PATHS: Final[frozenset[str]] = frozenset(
    {
        "src/provide/uterm/bridge/coordinator.py",
    }
)

BRIDGE_HUB_SOURCE_PATHS: Final[frozenset[str]] = frozenset(
    {
        "src/provide/uterm/server/bridge/hub/presence.py",
        "src/provide/uterm/server/bridge/hub/store.py",
        "src/provide/uterm/server/bridge/hub/polling_service.py",
        "src/provide/uterm/server/bridge/routes/rest_gui.py",
        "src/provide/uterm/server/bridge/routes/browser_handlers.py",
        "src/provide/uterm/server/bridge/hub/resume.py",
        "src/provide/uterm/server/bridge/routes/websockets_browser.py",
        "src/provide/uterm/server/bridge/routes/websockets_worker.py",
        "src/provide/uterm/server/bridge/routes/rest_workerctl.py",
        "src/provide/uterm/server/bridge/routes/rest.py",
        "src/provide/uterm/server/bridge/routes/websockets_impl.py",
        "src/provide/uterm/server/bridge/hub/core_delegates_lease.py",
        "src/provide/uterm/server/bridge/hub/core_delegates_connection.py",
        "src/provide/uterm/server/bridge/hub/semantics.py",
        "src/provide/uterm/server/bridge/hub/redaction.py",
        "src/provide/uterm/server/bridge/hub/redaction_defaults.py",
        "src/provide/uterm/server/bridge/hub/core_helpers.py",
        "src/provide/uterm/server/bridge/hub/connections.py",
        "src/provide/uterm/server/bridge/hub/router_redaction.py",
        "src/provide/uterm/server/bridge/hub/router_behavioral.py",
        "src/provide/uterm/server/bridge/hub/approvals.py",
        "src/provide/uterm/server/bridge/hub/router_broadcast.py",
        "src/provide/uterm/deckmux/_service.py",
        "src/provide/uterm/identity.py",
        "src/provide/uterm/bridge/schemas.py",
        *BRIDGE_COORDINATOR_SOURCE_PATHS,
    }
)

# The test selection used when a run is SCOPED to the bridge-hub perimeter
# (--paths / --changed-only). It is a deliberately narrow subset of the root
# pyproject's ``pytest_add_cli_args_test_selection``, not a mirror of it.
#
# That makes it a trap worth stating plainly: wiring a hub kill suite into
# pyproject.toml is NOT enough. A suite missing from this tuple still runs on a
# full-perimeter run and is silently dropped on a scoped one, so its mutants
# come back as phantom survivors on exactly the path a normal push takes. The
# failure is closed, not open — the gate goes red for mutants that are in fact
# covered — which reads as a regression in the source rather than a gap here.
# Seen on 2026-08-15: test_snapshot_diagnostics_kill.py was wired in pyproject
# only, and a scoped polling_service.py run reported 48 survivors against the
# full run's 16.
BRIDGE_HUB_MUTATION_TESTS: Final[tuple[str, ...]] = (
    # rest_gui.py — the /gui/ REST handlers. Without these a scoped run binds
    # zero tests to every rest_gui mutant and reports them "not checked" at
    # score 0.00, which reads as a crash rather than as an unmeasured file.
    "packages/provide-uterm-server/tests/bridge/test_rest_gui.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_gui_mutation_killing.py",
    "packages/provide-uterm-server/tests/server/test_gui_routes_integration.py",
    # Every reader of the events (ring, long-poll, SSE, hijack route, webhooks)
    # against the output policy of its role, in process and without a socket.
    "packages/provide-uterm-server/tests/server/test_event_output_policy.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_input_policy.py",
    "packages/provide-uterm-server/tests/server/test_gui_principal_bind.py",
    "packages/provide-uterm-server/tests/bridge/test_browser_handlers_mutations.py",
    "packages/provide-uterm-server/tests/bridge/test_browser_handlers_coverage.py",
    "packages/provide-uterm-server/tests/bridge/test_browser_handlers_resume.py",
    "packages/provide-uterm-server/tests/bridge/test_try_reclaim_hijack_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_input_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_resume_gates_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_resume_success_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_hijack_request_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_hijack_step_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_hijack_release_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_handle_browser_message_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_browser_handlers_small_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rollback_reclaimed_hijack_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_inspect_and_analyze_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_resume.py",
    "packages/provide-uterm-server/tests/bridge/test_resume_consume_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_resume_control_plane_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_dispatch_browser_event_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_resume_worker_on_disconnect_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_build_worker_frame_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_worker_hello_and_dispatch_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_workerctl_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_hijack_acquire_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_hijack_send_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_hijack_step_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_hijack_release_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_hijack_lease_reads_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_hijack_lease_privacy.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_worker_term_early_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_worker_term_loop_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_worker_arrivals.py",
    "packages/provide-uterm-server/tests/server/test_reads_that_cannot_be_answered.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_browser_term_early_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_browser_term_loop_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_behind_an_outbox.py",
    "packages/provide-uterm-server/tests/bridge/test_departure.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_core_delegates_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_semantics_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_redaction_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_core_helpers_kill.py",
    "packages/provide-uterm-server/tests/bridge/test_bridge.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_browser.py",
    "packages/provide-uterm-server/tests/server/test_ws_denial_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_resume.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_resume_2.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_regression.py",
    "packages/provide-uterm-server/tests/bridge/test_websockets_coverage.py",
    "packages/provide-uterm-server/tests/bridge/test_ws.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_regression_disconnect.py",
    "packages/provide-uterm-server/tests/bridge/test_worker_hello_protocol.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_exception_handling.py",
    "packages/provide-uterm-server/tests/bridge/test_worker_frame_validation.py",
    "packages/provide-uterm-server/tests/bridge/test_limits.py",
    "packages/provide-uterm-server/tests/bridge/test_semantics.py",
    "packages/provide-uterm-server/tests/bridge/test_redaction_defaults.py",
    "packages/provide-uterm-server/tests/bridge/test_connections_coverage.py",
    "packages/provide-uterm-server/tests/bridge/test_hub_mutation_killing.py",
    "packages/provide-uterm-server/tests/bridge/test_routes.py",
    "packages/provide-uterm-server/tests/bridge/test_routes_coverage.py",
    "packages/provide-uterm-server/tests/bridge/test_routes_regression.py",
    "packages/provide-uterm-server/tests/bridge/test_rest_lease_ownership.py",
    "packages/provide-uterm-server/tests/bridge/test_acquire_atomic.py",
    "packages/provide-uterm-server/tests/bridge/test_hub_routes_coverage.py",
    "packages/provide-uterm-server/tests/bridge/test_owned_input_fencing.py",
    "packages/provide-uterm-server/tests/bridge/test_shared_input.py",
    "packages/provide-uterm-server/tests/bridge/test_ws_routes_coverage.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_security_audit.py",
    "packages/provide-uterm-server/tests/server/test_route_coverage.py",
    "packages/provide-uterm-server/tests/server/test_api_auth_part1.py",
    "packages/provide-uterm-server/tests/bridge/test_snapshot_ingest_counters.py",
    "packages/provide-uterm-server/tests/bridge/test_unsolicited_snapshot_integration.py",
    "packages/provide-uterm-server/tests/bridge/test_snapshot_event_correlation.py",
    "packages/provide-uterm/tests/deckmux/test_presence.py",
    "packages/provide-uterm/tests/deckmux/test_hub_mixin.py",
    "packages/provide-uterm/tests/deckmux/test_transfer.py",
    "packages/provide-uterm/tests/deckmux/test_protocol.py",
    "packages/provide-uterm/tests/deckmux/test_names.py",
    "packages/provide-uterm/tests/deckmux/test_edge.py",
    "packages/provide-uterm/tests/deckmux/test_service_mutants.py",
    "packages/provide-uterm/tests/deckmux/test_connections.py",
    "packages/provide-uterm/tests/test_identity.py",
    "packages/provide-uterm-server/tests/bridge/test_presence_protocol.py",
    "packages/provide-uterm/tests/bridge/test_coordinator_units.py",
    "packages/provide-uterm-server/tests/bridge/test_hub_polling_coverage.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_polling_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_store_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_store_policy_kill.py",
    # Covers both halves of the 2163d535 diagnostics: presence.request_snapshot
    # (snapshot_req_undelivered) and polling_service.wait_for_snapshot
    # (snapshot_wait_timeout), so it is in scope for two of the source paths above.
    "packages/provide-uterm-server/tests/bridge/hub/test_snapshot_diagnostics_kill.py",
    # router_redaction.py — the frame-field redaction helpers. Their unit suite
    # was wired into NEITHER list, so a scoped run bound zero tests to all 106
    # mutants and reported them "not checked" at score 0.00, which reads as a
    # crash rather than as an unmeasured file.
    "packages/provide-uterm-server/tests/bridge/test_snapshot_redaction.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_redaction_kill.py",
    # router_behavioral.py — keystroke ring buffers, the audit loop, and the
    #   policy-gate deny path. The audit paths are also covered by
    #   test_easy_coverage_gaps_part{2,4}.py, which are deliberately NOT wired:
    #   part2 does `from tests.helpers import http_mock`, and that absolute
    #   import resolves only under the server package's own rootdir, not from
    #   the repo root the mutants tree runs in. mutmut's baseline run is -x, so
    #   that one unrelated ModuleNotFoundError aborted all 112 mutants before a
    #   single one was checked. A dedicated kill suite covers those paths here.
    "packages/provide-uterm-server/tests/bridge/hub/test_router.py",
    "packages/provide-uterm-server/tests/bridge/test_heuristics.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_behavioral_kill.py",
    # approvals.py — the approval_store service. AGENTS.md describes it as one of
    #   the nine hub services on the perimeter; it was never in source_paths.
    "packages/provide-uterm-server/tests/bridge/test_approvals.py",
    "packages/provide-uterm-server/tests/bridge/test_approval_claim.py",
    "packages/provide-uterm-server/tests/bridge/test_mem_pruning.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_approvals_kill.py",
    # router_broadcast.py — the startup window, egress fence, and browser fan-out.
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_send_worker_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_fanout_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_failure_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_startup_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_hijack_payload_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_hijack_recovery_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_router_broadcast_policy_kill.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_startup_broadcast_window.py",
    "packages/provide-uterm-server/tests/bridge/hub/test_startup_window_redaction.py",
    "packages/provide-uterm-server/tests/bridge/test_snapshot_egress_fence.py",
    "packages/provide-uterm-server/tests/bridge/test_snapshot_broadcast_trace.py",
    "packages/provide-uterm-server/tests/bridge/test_browser_quota_leak_m5.py",
    "packages/provide-uterm-server/tests/bridge/test_snapshot_redaction.py",
)


# Perimeter files that legitimately generate ZERO mutants, and why.
#
# A `--paths` run over a file with no mutable surface exits 0 with score 0.00.
# That is correct for a re-export shim, but it means a perimeter entry can sit
# in source_paths enforcing nothing while its leg reports success -- the file
# reads as covered by the strongest gate in the repo when it is covered by
# none of it. Blanket-accepting every empty target hides that; requiring the
# file to be named here turns a silent hole into a stated decision.
#
# The gate FAILS on an undeclared zero-mutant target. If a file lands here,
# check first whether it just became invisible: mutmut skips any decorated
# CLASS outright (mutation/file_mutation.py -- "if isinstance(node,
# cst.ClassDef) and len(node.decorators): return True"), so putting
# @dataclass on a class removes every one of its methods from the gate
# without changing a line of their logic.
KNOWN_ZERO_MUTANT_PATHS: Final[dict[str, str]] = {
    "src/provide/uterm/server/app/factory.py": "11-line re-export shim; no statements to mutate.",
    "src/provide/uterm/server/bridge/hub/router.py": "11-line re-export shim; no statements to mutate.",
    "src/provide/uterm/bridge/schemas.py": (
        "35 Pydantic model declarations and no function bodies -- the same 0-mutant shape as "
        "manager/config.py. Wire-format drift is caught by codegen_frames.py --check instead."
    ),
    "src/provide/uterm/control_channel_patterns.py": (
        "Both classes are @dataclass, and mutmut skips decorated classes entirely, so all seven "
        "methods are invisible to it -- including LinkPattern.__post_init__, which is the check "
        "that stops a link pattern declaring an action outside _VALID_ACTIONS. NOT equivalent to "
        "being safe: that logic is enforced by test_control_channel_patterns.py alone, with no "
        "mutation backstop. Kept in the perimeter deliberately so this entry has to be read."
    ),
}


def undeclared_zero_mutant_paths(source_paths: list[str] | None) -> list[str]:
    """Return targets that produced no mutants without being declared above."""
    if not source_paths:
        return []
    return [path for path in source_paths if path not in KNOWN_ZERO_MUTANT_PATHS]


def uv_mutmut_cmd(python_version: str | None, *args: str) -> list[str]:
    base = ["uv", "run"]
    if python_version:
        base.extend(["--python", python_version])
    return [*base, "mutmut", *args]


def state_counts_from(mutants: list[tuple[str, str]]) -> dict[str, int]:
    counts: dict[str, int] = {}
    for _name, state in mutants:
        counts[state] = counts.get(state, 0) + 1
    return counts


def mutation_score(stats: dict[str, int]) -> float:
    total = int(stats.get("total", 0))
    if total <= 0:
        return 0.0
    return (int(stats.get("killed", 0)) / total) * 100.0


def scoped_test_selection(source_paths: list[str] | None) -> tuple[str, ...] | None:
    if not source_paths:
        return None
    selected = set(source_paths)
    if selected and selected <= PROCESS_MANAGER_SOURCE_PATHS:
        return PROCESS_MANAGER_MUTATION_TESTS
    if selected and selected <= OWN_SUITES.keys():
        return tuple(dict.fromkeys(suite for path in source_paths for suite in OWN_SUITES[path]))
    if selected and selected <= BRIDGE_HUB_SOURCE_PATHS:
        return BRIDGE_HUB_MUTATION_TESTS
    return None


def seed_mutants_config(
    source_paths: list[str] | None = None,
    test_selection: tuple[str, ...] | None = None,
) -> None:
    mutants = Path("mutants")
    mutants.mkdir(parents=True, exist_ok=True)
    for config_name in CONFIG_FILES:
        src = Path(config_name)
        if src.exists():
            shutil.copy2(src, mutants / config_name)
    sanitize_mutants_pyproject(mutants / "pyproject.toml", source_paths=source_paths, test_selection=test_selection)


def sanitize_mutants_pyproject(
    path: Path,
    *,
    source_paths: list[str] | None,
    test_selection: tuple[str, ...] | None = None,
    strip_workspace: bool = True,
) -> None:
    if not path.exists():
        return
    text = path.read_text(encoding="utf-8")
    updated = text
    for arg in MUTMUT_INCOMPATIBLE_PYTEST_ARGS:
        updated = updated.replace(f'"{arg}",\n', "")
        updated = updated.replace(f'"{arg}"', "")
    if strip_workspace:
        updated = re.sub(r"^\[tool\.uv\.workspace\]\n(?:.*\n)*?\n", "\n", updated, flags=re.MULTILINE)
        updated = re.sub(r"^\[tool\.uv\.sources\]\n(?:.*\n)*?\n", "\n", updated, flags=re.MULTILINE)
    if source_paths:
        encoded = ", ".join(f'"{item}"' for item in source_paths)
        updated, count = re.subn(
            r"^source_paths\s*=\s*\[[\s\S]*?\]",
            f"source_paths = [{encoded}]",
            updated,
            count=1,
            flags=re.MULTILINE,
        )
        if count != 1:
            raise RuntimeError("failed to rewrite source_paths in mutants/pyproject.toml")
    if test_selection:
        encoded_tests = ",\n".join(f'    "{item}"' for item in test_selection)
        updated, count = re.subn(
            r"^pytest_add_cli_args_test_selection\s*=\s*\[[\s\S]*?^\]",
            f"pytest_add_cli_args_test_selection = [\n{encoded_tests}\n]",
            updated,
            count=1,
            flags=re.MULTILINE,
        )
        if count != 1:
            raise RuntimeError("failed to rewrite pytest_add_cli_args_test_selection in mutants/pyproject.toml")
    if updated != text:
        path.write_text(updated, encoding="utf-8")
