#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check shared boundary cases and run their native tests in each port."""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = (
    "spec/telemetry_trace.json",
    "spec/manager_diagnostics.json",
    "spec/sweep_diagnostics.json",
    "spec/manager_state.json",
    "spec/gateway_redirects.json",
    "spec/inspect_actions.json",
    "spec/tunnel_registration.json",
    "packages/provide-uterm-ts/testdata/tunnelclient_golden.json",
)


def depth(value: object) -> int:
    if isinstance(value, dict):
        return 1 + max(map(depth, value.values()), default=0)
    if isinstance(value, list):
        return 1 + max(map(depth, value), default=0)
    return 0


def validate_trace(rows: list[dict]) -> None:
    """Check the trace contract independently of each SDK's parser."""
    parent = re.compile(r"00-(?!0{32}-)[0-9a-f]{32}-(?!0{16}-)[0-9a-f]{16}-[0-9a-f]{2}")
    cases: set[tuple[str, ...]] = set()
    flags: set[str] = set()
    for row in rows:
        values = row["headers"]
        if not isinstance(values, list) or not all(isinstance(item, str) for item in values):
            raise ValueError("telemetry_trace requires a list of header values")
        accepted = len(values) == 1 and parent.fullmatch(values[0]) is not None
        if row["accepted"] is not accepted:
            raise ValueError("telemetry_trace has a wrong acceptance verdict")
        if accepted:
            flags.add(values[0][-2:])
        cases.add(tuple(values))
    if len(rows) != 25 or len(cases) != len(rows) or () not in cases or flags != {"00", "01", "03", "fe"}:
        raise ValueError("telemetry_trace needs distinct cases including absence and valid trace flags")
    if not any(len(headers) == 2 and headers[0] == headers[1] for headers in cases):
        raise ValueError("telemetry_trace needs a repeated header")


def validate(root: Path) -> None:
    """Check the intent of the boundary examples independently of native parsers."""
    trace, manager, sweep, state, redirect, inspect, registration, watch = (
        json.loads((root / path).read_text(encoding="utf-8")) for path in FIXTURES
    )
    validate_trace(trace)
    if not isinstance(manager, dict) or not (
        isinstance(manager.get("marker"), str)
        and re.fullmatch(r"[a-z-]{8,64}", manager["marker"])
        and manager.get("path") == "/unknown/" + manager["marker"]
        and manager.get("refusal_event") == "foreign_page_refused"
        and manager.get("policy_event") == "spawn_policy_webhook_failed"
    ):
        raise ValueError("manager_diagnostics needs a marked path and both manager events")
    if not isinstance(sweep, dict) or not (
        isinstance(sweep.get("marker"), str)
        and re.fullmatch(r"[a-z-]{8,64}", sweep["marker"])
        and sweep.get("events") == ["recording_retention_sweep", "recording_retention_sweep_error"]
    ):
        raise ValueError("sweep_diagnostics needs a private marker and success and failure events")
    if not isinstance(state, dict) or not (
        state.get("name") == "state.json"
        and state.get("neighbors") == ["state.tmp", "state.json.tmp"]
        and state.get("mode") == "0600"
        and isinstance(state.get("content"), str)
        and state["content"]
    ):
        raise ValueError("manager_state needs both temporary names and owner-only permissions")
    allowed, refused = set(redirect["accepted"]), set(redirect["rejected"])
    if (
        redirect["max_bytes"] != 8192
        or allowed & refused
        or not {"/", "/next%20room?q=%23"} <= allowed
        or not {"//other", "/a#b", "/a b", "/\x00", "/\x7f", "/\x8a"} <= refused
    ):
        raise ValueError("gateway_redirects needs distinct safe paths and refusal cases")

    for name, rows, key in (("inspect_actions", inspect, "text"), ("tunnel_registration", registration, "body")):
        levels = set()
        for row in rows:
            if type(row["accept"]) is not bool or not isinstance(row[key], str):
                raise ValueError(f"{name} needs a string payload and a boolean verdict")
            try:
                parsed = json.loads(row[key])
            except json.JSONDecodeError:
                parsed = None
            if row["accept"] and not isinstance(parsed, dict):
                raise ValueError(f"{name} accepts a malformed message")
            levels.add((depth(parsed), row["accept"]))
        if not {(64, True), (65, False)} <= levels:
            raise ValueError(f"{name} needs examples at both sides of the nesting limit")

    actions = {row["text"]: row["accept"] for row in inspect}
    invalid = (
        "[]",
        "null",
        "{}",
        '{"type":"other"}',
        '{"type":"http_inspect_toggle"}',
        '{"type":"http_intercept_toggle"}',
        '{"type":"http_intercept_toggle","enabled":"false"}',
        '{"type":"http_action","id":1,"action":"drop"}',
        '{"type":"http_action","id":"r1","action":"other"}',
        '{"type":"http_action","id":"r1","action":"modify","headers":[]}',
        '{"type":"http_action","id":"r1","action":"modify","body_b64":"YR=="}',
    )
    if len(actions) != len(inspect) or any(actions.get(text) is not False for text in invalid):
        raise ValueError("inspect_actions needs distinct refusal cases for malformed controls")
    if any(type(row["padding"]) is not int or not 0 <= row["padding"] <= 65537 for row in registration):
        raise ValueError("tunnel_registration needs bounded integer padding")
    lengths = {(len(row["body"].encode()) + row["padding"], row["accept"]) for row in registration}
    if not {(65536, True), (65537, False)} <= lengths:
        raise ValueError("tunnel_registration needs both sides of the UTF-8 byte limit")
    if any(type(row["bytes"]) is not int or type(row["valid"]) is not bool for row in watch["message_limits"]):
        raise ValueError("tunnelclient_golden needs integer byte counts and boolean verdicts")
    limits = {row["bytes"]: row["valid"] for row in watch["message_limits"]}
    if any(limits.get(n) is not (1 <= n <= 16777216) for n in (0, 1, 1048576, 16777216, 16777217)):
        raise ValueError("tunnelclient_golden needs the default and both message-size boundaries")


class Suite(NamedTuple):
    directory: str
    command: tuple[str, ...]
    passed: str
    required: tuple[str, ...]


RUST_CASES = (
    "an_unreadable_config_runs_as_the_default_type_without_logging_it",
    "saves_use_their_own_private_temporary_file",
    "a_refusal_event_keeps_the_requested_path_private",
    "only_one_valid_traceparent_is_bound_without_caller_fields",
    "a_delivery_belongs_to_the_trace_it_was_asked_for_in",
    "the_sdk_admits_request_logs_by_consent_and_sampling",
    "credentials_that_are_taken_are_not_written_down",
    "shared_redirect_paths",
    "actions_have_the_same_shape_in_both_encodings",
    "registration_answers_have_byte_depth_and_type_limits",
    "watch_and_control_message_limits",
    "a_message_past_the_limit_ends_the_connection",
    "the_tree_is_sound_and_has_the_reference_commands_and_options",
    "every_command_takes_what_it_takes_in_the_reference",
)
GO_CASES = (
    "TestWorkerConfigDiagnostics",
    "TestStateFilePrivacy",
    "TestPolicyDiagnosticFields",
    "TestForeignPageDiagnostics",
    "TestRequestTraceCorpus",
    "TestRequestTelemetryAdmission",
    "TestSharedRedirectPaths",
    "TestInspectActionCorpus",
    "TestTunnelRegistrationCorpus",
    "TestTunnelRegistrationRefusal",
    "TestWatchMessageLimits",
    "TestWatchReadLimit",
)
CSHARP_CASES = (
    "Worker_config_errors_keep_the_path_private",
    "State_saves_are_private_and_preserve_neighboring_files",
    "Manager_faults_log_the_exception_type_without_a_path_or_exception_message",
    "A_single_valid_traceparent_flows_only_within_its_request",
    "Http_logs_use_only_the_route_template_or_a_fixed_fallback",
    "Request_traces_respect_consent_and_never_bind_user_baggage",
    "The_host_can_suppress_all_three_signals",
    "Redirect_paths_match_the_shared_corpus",
    "Redirect_warnings_omit_the_destination",
    "Answers_have_byte_depth_and_field_type_limits",
    "Only_known_action_objects_change_inspection_state_or_release_a_request",
    "Invalid_text_in_an_action_leaves_the_gate_alone",
    "Watch_and_control_accept_the_shared_message_limits",
)
SUITES = {
    "rust": Suite(
        "packages/provide-uterm-rust",
        (
            "cargo",
            "test",
            "--locked",
            "--all-features",
            "--lib",
            "--test",
            "server_admin_webhooks",
            "--test",
            "cli_server_secrets",
            "--test",
            "gateway_policy",
            "--test",
            "tunnelclient_inspect",
            "--test",
            "tunnelclient_client",
            "--test",
            "client_control_ws",
            "--test",
            "cli_commands",
            "--test",
            "cli_commandline",
            "--",
            *RUST_CASES,
        ),
        r"^test .* \.\.\. ok$",
        RUST_CASES,
    ),
    "python": Suite(
        ".",
        (
            sys.executable,
            "-m",
            "pytest",
            "-o",
            "addopts=--import-mode=importlib",
            "-v",
            "--color=no",
            "packages/provide-uterm-server/tests/server/test_request_telemetry.py",
            "tests/scripts/test_telemetry_packages.py",
            "tests/scripts/test_telemetry_privacy.py",
            (
                "packages/provide-uterm-platform/tests/manager/manager/test_process_kill_part04.py"
                "::TestLoadWorkerTypeKills::test_read_failure_logs_warning"
            ),
            (
                "packages/provide-uterm-platform/tests/manager/manager/test_core.py"
                "::TestStatePersistence::test_saves_use_their_own_private_temporary_file"
            ),
            "packages/provide-uterm-server/tests/gateway/test_redirect.py",
            "packages/provide-uterm-server/tests/tunnel/test_registration_bounds.py",
            "packages/provide-uterm-server/tests/tunnel/test_run_inspect_integration_part2.py",
            "packages/provide-uterm-server/tests/tunnel/test_watch_cli.py::TestWatchArgParsing",
        ),
        r" PASSED\b",
        (
            "test_saves_use_their_own_private_temporary_file",
            "test_read_failure_logs_warning",
            "test_trace_headers",
            "test_sdk_policy_and_stderr",
            "test_access_log_uses_only_route_templates",
            "test_telemetry_release",
            "test_python_distributions_declare_telemetry",
            "test_all_javascript_distributions_resolve_the_same_sdk",
            "test_go_and_dotnet_declare_the_same_sdk",
            "test_diagnostic_keeps_the_event_private_fields_stay_local",
            "test_no_direct_exception_payloads_in_sdk_events",
            "test_http_filter_is_scoped_to_the_call",
            "test_application_logs_use_the_sdk",
            "test_shared_paths",
            "test_redirect_diagnostics_omit_paths_and_connection_errors",
            "test_registration_limits",
            "test_inspect_action_messages",
            "test_ws_receiver_handles_invalid_json",
            "test_message_limits",
        ),
    ),
    "go": Suite(
        "packages/provide-uterm-go",
        (
            "go",
            "test",
            "-race",
            "-count=1",
            "-v",
            "./cli",
            "./gateway",
            "./server",
            "./manager",
            "-run",
            "^(" + "|".join(GO_CASES) + ")$",
        ),
        r"^--- PASS: ",
        GO_CASES,
    ),
    "typescript": Suite(
        "packages/provide-uterm-ts",
        (
            "node",
            "../../node_modules/vitest/vitest.mjs",
            "run",
            "--maxWorkers=2",
            "--reporter=verbose",
            "src/telemetry/get-logger.test.ts",
            "src/manager/spawn-policy.test.ts",
            "src/manager/fleet.test.ts",
            "src/manager/worker-setup.test.ts",
            "src/server/request-trace.test.ts",
            "src/gateway/upstream.test.ts",
            "src/tunnelclient/register.test.ts",
            "src/tunnelclient/inspect-proxy.test.ts",
            "src/cli/watch-command.test.ts",
            "src/client/control-ws.test.ts",
        ),
        r"^\s*✓ ",
        (
            "writes a private file without touching neighboring temporary files",
            "goes on without what it cannot read, and does not say what is in it",
            "checks all shared traceparent cases",
            "keeps the policy destination out of diagnostics",
            "uses the host's logger and its consent and sampling decisions",
            "keeps CLI stdout for program output",
            "correlates overlapping requests",
            "preserves accepted paths",
            "checks the reply",
            "is an action or nothing",
            "checks --max-message-bytes",
            "bytes at construction",
        ),
    ),
    "csharp": Suite(
        "packages/provide-uterm-csharp",
        (
            "dotnet",
            "test",
            "--no-restore",
            "tests/Provide.Uterm.Tests",
            "-c",
            "Release",
            "--logger",
            "console;verbosity=normal",
            "--filter",
            "|".join(f"FullyQualifiedName~{case}" for case in CSHARP_CASES),
        ),
        r"^\s*Passed ",
        CSHARP_CASES,
    ),
}


def verify(suite: Suite, output: str) -> None:
    """A successful command with no matching tests cannot establish parity."""
    lines = re.sub(r"\x1b\[[0-9;]*m", "", output).splitlines()
    passed = [line for line in lines if re.search(suite.passed, line)]
    # Each registration example runs in share, inspect and tunnel in Python.
    # Vitest reports a separate result for each row of its parameterized cases.
    required_counts = {
        "test_registration_limits": 27,
        "test_trace_headers": 25,
        "test_sdk_policy_and_stderr": 3,
        "test_access_log_uses_only_route_templates": 3,
        "test_telemetry_release": 3,
        "test_diagnostic_keeps_the_event_private_fields_stay_local": 7,
        "test_python_distributions_declare_telemetry": 7,
        "Http_logs_use_only_the_route_template_or_a_fixed_fallback": 2,
        "Request_traces_respect_consent_and_never_bind_user_baggage": 3,
        "The_host_can_suppress_all_three_signals": 2,
        "Redirect_warnings_omit_the_destination": 2,
        "checks the reply": 9,
        "is an action or nothing": 46,
        "checks --max-message-bytes": 5,
        "bytes at construction": 5,
    }
    missing = [name for name in suite.required if sum(name in line for line in passed) < required_counts.get(name, 1)]
    if missing:
        raise ValueError(f"{suite.directory} missing passed tests: {', '.join(missing)}")


def run(suite: Suite) -> None:
    result = subprocess.run(
        suite.command,
        cwd=ROOT / suite.directory,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    try:
        result.check_returncode()
        verify(suite, result.stdout)
    except (ValueError, subprocess.CalledProcessError):
        print(result.stdout, file=sys.stderr)
        raise


def execute(backends: list[str]) -> None:
    for backend in backends:
        suite = SUITES[backend]
        if not shutil.which(suite.command[0]):
            raise FileNotFoundError(suite.command[0])
        if backend == "typescript" and not (ROOT / suite.directory / suite.command[1]).is_file():
            raise FileNotFoundError("install the workspace Vitest dependency first")
    for backend in backends:
        print(f"Checking {backend}", flush=True)
        run(SUITES[backend])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--validate-only", action="store_true")
    parser.add_argument("--backend", action="append", choices=SUITES)
    args = parser.parse_args()
    try:
        validate(ROOT)
        if not args.validate_only:
            execute(args.backend or list(SUITES))
    except (OSError, ValueError, TypeError, KeyError, subprocess.CalledProcessError) as error:
        print(f"Tunnel security check failed: {error}", file=sys.stderr)
        return 1
    print("Tunnel security checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
