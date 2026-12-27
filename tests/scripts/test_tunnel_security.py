#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check the short five-port security run before spending time on full suites."""

from __future__ import annotations

import json
import shutil
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from scripts import run_tunnel_security as gate


@pytest.fixture
def cases(tmp_path: Path) -> Path:
    for path in gate.FIXTURES:
        dest = tmp_path / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / path, dest)
    return tmp_path


def test_reviewed_cases_cover_both_sides_of_the_limits() -> None:
    gate.validate(ROOT)
    assert tuple(gate.SUITES) == ("rust", "python", "go", "typescript", "csharp")


@pytest.mark.parametrize("name", ["gateway_redirects", "inspect_actions", "tunnel_registration", "tunnelclient_golden"])
def test_missing_edge_fails_before_execution(cases: Path, name: str) -> None:
    path = next(cases / item for item in gate.FIXTURES if item.endswith(f"{name}.json"))
    data = json.loads(path.read_text())
    if name == "gateway_redirects":
        data["rejected"].remove("/\u008a")
    elif name == "inspect_actions":
        data[:] = [row for row in data if row["accept"]]
    elif name == "tunnel_registration":
        data[0]["padding"] -= 1
    else:
        data["message_limits"].pop()
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match=name):
        gate.validate(cases)


@pytest.mark.parametrize(
    "invalid",
    [
        "[]",
        '{"type":"http_inspect_toggle"}',
        '{"type":"http_intercept_toggle","enabled":"false"}',
        '{"type":"http_action","id":"r1","action":"other"}',
        '{"type":"http_action","id":"r1","action":"modify","body_b64":"YR=="}',
    ],
)
def test_a_changed_verdict_with_the_same_number_of_rows_fails(cases: Path, invalid: str) -> None:
    path = cases / "spec/inspect_actions.json"
    data = json.loads(path.read_text())
    for row in data:
        if row["text"] == invalid:
            row["accept"] = True
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match="inspect_actions"):
        gate.validate(cases)


def test_no_runner_starts_before_all_requested_tools_exist(monkeypatch) -> None:
    monkeypatch.setattr(shutil, "which", lambda name: None if name == "dotnet" else name)
    monkeypatch.setattr(gate, "run", lambda *_: pytest.fail("started before all tools checked"))
    with pytest.raises(FileNotFoundError, match="dotnet"):
        gate.execute(["rust", "csharp"])


@pytest.mark.parametrize("backend", ["rust", "python", "go", "typescript", "csharp"])
def test_successful_process_with_skipped_or_missing_cases_fails(backend: str) -> None:
    suite = gate.SUITES[backend]
    with pytest.raises(ValueError):
        gate.verify(suite, "0 failed\n" + "\n".join(f"SKIPPED {name}" for name in suite.required))


@pytest.mark.parametrize(
    ("case", "total"),
    [("test_registration_limits", 27), ("test_diagnostic_keeps_the_event_private_fields_stay_local", 7)],
)
def test_one_skipped_row_among_passes_is_detected(case: str, total: int) -> None:
    suite = gate.SUITES["python"]
    counts = {
        "test_trace_headers": 25,
        "test_sdk_policy_and_stderr": 3,
        "test_access_log_uses_only_route_templates": 3,
        "test_telemetry_release": 3,
        "test_diagnostic_keeps_the_event_private_fields_stay_local": 7,
        "test_registration_limits": 27,
        "test_python_distributions_declare_telemetry": 7,
    }
    rest = [
        f"{name}[{index}] PASSED" for name in suite.required if name != case for index in range(counts.get(name, 1))
    ]
    passed = [f"{case}[{index}] PASSED" for index in range(total)]
    gate.verify(suite, "\n".join(rest + passed))
    with pytest.raises(ValueError, match=case):
        gate.verify(suite, "\n".join(rest + passed[:-1] + [f"{case}[{total - 1}] SKIPPED"]))


@pytest.mark.parametrize("value", [-1, 0.5, False, 1000000])
def test_registration_padding_must_be_a_bounded_integer(cases: Path, value: object) -> None:
    path = cases / "spec/tunnel_registration.json"
    data = json.loads(path.read_text())
    data[-1]["padding"] = value
    path.write_text(json.dumps(data))
    with pytest.raises(ValueError, match="tunnel_registration"):
        gate.validate(cases)


@pytest.mark.parametrize(
    ("backend", "required"),
    [
        ("rust", "only_one_valid_traceparent_is_bound_without_caller_fields"),
        ("python", "test_trace_headers"),
        ("go", "TestRequestTraceCorpus"),
        ("typescript", "checks all shared traceparent cases"),
        ("csharp", "A_single_valid_traceparent_flows_only_within_its_request"),
    ],
)
def test_all_ports_replay_request_traces(backend: str, required: str) -> None:
    assert required in gate.SUITES[backend].required


def test_manifest_checks_are_required() -> None:
    assert {
        "test_python_distributions_declare_telemetry",
        "test_all_javascript_distributions_resolve_the_same_sdk",
        "test_go_and_dotnet_declare_the_same_sdk",
        "test_diagnostic_keeps_the_event_private_fields_stay_local",
        "test_no_direct_exception_payloads_in_sdk_events",
        "test_http_filter_is_scoped_to_the_call",
    } <= set(gate.SUITES["python"].required)


@pytest.mark.parametrize("change", ["omit", "invert", "duplicate"])
def test_trace_fixture_keeps_its_boundaries(cases: Path, change: str) -> None:
    path = cases / "spec/telemetry_trace.json"
    rows = json.loads(path.read_text())
    if change == "omit":
        rows.pop(0)
    elif change == "invert":
        rows[2]["accepted"] = False
    else:
        rows[-1] = rows[0]
    path.write_text(json.dumps(rows))
    with pytest.raises(ValueError, match="telemetry_trace"):
        gate.validate(cases)


def test_manager_diagnostic_marker_must_be_in_the_path(cases: Path) -> None:
    path = cases / "spec/manager_diagnostics.json"
    fixture = json.loads(path.read_text())
    fixture["path"] = "/unknown/unrelated"
    path.write_text(json.dumps(fixture))
    with pytest.raises(ValueError, match="manager_diagnostics"):
        gate.validate(cases)


def test_sweep_diagnostics_cover_both_outcomes(cases: Path) -> None:
    path = cases / "spec/sweep_diagnostics.json"
    fixture = json.loads(path.read_text())
    fixture["events"].pop()
    path.write_text(json.dumps(fixture))
    with pytest.raises(ValueError, match="sweep_diagnostics"):
        gate.validate(cases)


def test_manager_state_keeps_both_neighbors_and_private_mode(cases: Path) -> None:
    path = cases / "spec/manager_state.json"
    fixture = json.loads(path.read_text())
    for key, value in (("mode", "0644"), ("neighbors", ["state.tmp"])):
        path.write_text(json.dumps({**fixture, key: value}))
        with pytest.raises(ValueError, match="manager_state"):
            gate.validate(cases)
