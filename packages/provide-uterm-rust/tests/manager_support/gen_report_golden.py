#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Captures how the Python manager's worker self-report routes validate a body.

Run from the repository root:

    uv run python packages/provide-uterm-rust/tests/manager_support/gen_report_golden.py
"""

from __future__ import annotations

import json
import tempfile
from pathlib import Path
from typing import Any

from fastapi.testclient import TestClient

from provide.uterm.manager.app import create_manager_app
from provide.uterm.manager.config import ManagerConfig

TEXT = ["state", "session_id", "error_message", "error_type", "exit_reason", "last_action", "respawned_from"]
NUMBERS = ["pid", "last_manager_command_seq"]
TIMES = [
    "started_at",
    "stopped_at",
    "completed_at",
    "error_timestamp",
    "last_action_time",
    "status_reported_at",
    "reported_at",
    "last_update_time",
]
SAMPLES: list[Any] = [None, True, 0, 2, 2.5, "", "x", "5", [], {"a": 1}]
NUMERIC: list[Any] = [
    False, -3, 2.0, 2**63 - 1, 9.1e18, 1e19, 1e300, " 5 ", "5.0", "5.", "5.5", ".5", "+5", "-5", "--5", "+ 5", "+",
    "007", "1_000", "1_000.0", "_1", "1_", "1__0", "1_.0", "1e3", "1_0e3", "0x1", "true", "nan", "-inf", "Infinity",
    "\u0663", "5\n",
]  # fmt: skip
ROWS: list[Any] = [[{}], [1], [{"a": 1}, 2, "x"]]


def bodies() -> list[dict[str, Any]]:
    cases = [{field: value} for field in TEXT for value in SAMPLES]
    cases += [{field: value} for field in NUMBERS + TIMES for value in SAMPLES + NUMERIC]
    cases += [{"recent_actions": value} for value in SAMPLES + ROWS]
    cases.append({"recent_actions": 1, "pid": "x", "state": 5, "started_at": [], "error_type": 1, "agent_id": 7})
    return cases


def trimmed(detail: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Drops what only FastAPI's own envelope carries: the body prefix and the input."""
    return [
        {"type": e["type"], "loc": e["loc"][1:] if e["loc"][0] == "body" else e["loc"], "msg": e["msg"]} for e in detail
    ]


def capture() -> dict[str, list[dict[str, Any]]]:
    golden: dict[str, list[dict[str, Any]]] = {"register": [], "status": []}
    with tempfile.TemporaryDirectory() as directory:
        config = ManagerConfig(
            timeseries_dir=directory, log_dir=directory, state_file=f"{directory}/state.json", max_agents=1
        )
        app, manager = create_manager_app(config)
        client = TestClient(app)
        for route, results in golden.items():
            for body in bodies():
                manager.agents.clear()
                response = client.post(f"/agent/agent_001/{route}", json=body)
                case: dict[str, Any] = {"body": body, "status": response.status_code}
                if response.status_code == 422:
                    case["detail"] = trimmed(response.json()["detail"])
                elif route == "register":
                    stored = json.loads(manager.agents["agent_001"].model_dump_json())
                    case["stored"] = {k: stored[k] for k in body if k in stored and k != "last_update_time"}
                results.append(case)
    return golden


if __name__ == "__main__":
    text = json.dumps(capture(), indent=1, sort_keys=True)
    Path(__file__).with_name("report_golden.json").write_text(text + "\n", encoding="utf-8")
