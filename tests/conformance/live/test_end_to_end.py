#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The harness against a real server, and against a server that lies.

Everything else in this directory tests the harness's parts. This runs the
whole of it — a real reference server on a real ephemeral port, a real client
in another process — and then does the thing a parity harness is worthless
without: proves it *fails* when a cell diverges.

A harness nobody has watched fail is a harness nobody knows works.
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

import pytest
from harness.drivers import DriverSpec
from harness.matrix import run_matrix
from harness.registry import REPO_ROOT, available
from harness.scenario import SCENARIO_DIR, load_scenario, load_scenarios

pytestmark = pytest.mark.slow

_REAL_DRIVER = REPO_ROOT / "conformance/live/drivers/python/driver.py"


def _python() -> DriverSpec:
    # As the matrix has it, with what it can do: a client that names nothing is
    # not asked the scenarios that need something.
    return available(REPO_ROOT, only=["python"]).clients[0]


def _server() -> DriverSpec:
    server_impl = os.environ.get("SERVER_IMPL", "python")
    found = available(REPO_ROOT, only=[server_impl])
    if not found.servers:
        pytest.fail(f"Server implementation '{server_impl}' not found in registry or unavailable.")
    return found.servers[0]


def _liar(tmp_path: Path, patch: str) -> DriverSpec:
    """A client driver that runs the real one, then alters what it reports.

    It is the only way to prove the comparison bites: a server that diverges
    is exactly a cell whose observations differ from the reference's, and this
    manufactures one without having to break a real server to do it.
    """
    script = tmp_path / "liar.py"
    script.write_text(
        "import json, subprocess, sys\n"
        f"real = {str(_REAL_DRIVER)!r}\n"
        "done = subprocess.run([sys.executable, real, *sys.argv[1:]], capture_output=True, text=True)\n"
        "lines = [line for line in done.stdout.splitlines() if line.strip()]\n"
        "result = json.loads(lines[-1])\n"
        f"{patch}\n"
        "print(json.dumps(result))\n"
    )
    return DriverSpec(language="go", command=(sys.executable, str(script)), cwd=REPO_ROOT)


def _why(report: object) -> list[tuple[str, str, str | None, list[str]]]:
    """Explain a failed run in terms of the cells that actually failed it.

    Two things this must not do, both of which it used to. It must not report a
    cell whose capability was unsupported: those are printed by the harness and
    deliberately do NOT count against a run, so listing them here implicates an
    innocent cell and sends the reader after a capability gap that is not the
    problem. And it must not describe a cell by its failures alone — an
    ``error`` cell has none, because it never got far enough to compare
    anything, so the whole message rendered as ``[]`` and said nothing at all.
    The status and the harness's own ``detail`` are the only record of why.
    """
    return [
        (cell.scenario_id, cell.status, cell.detail, [failure.message for failure in cell.failures])
        for cell in report.cells
        if cell.counts_against_the_run
    ]


@pytest.fixture(scope="module")
def health_scenario() -> object:
    return next(one for one in load_scenarios(SCENARIO_DIR) if one.id == "001_health")


class TestAgainstTheRealServer:
    def test_the_reference_talks_to_itself(self, health_scenario: object) -> None:
        report = run_matrix([health_scenario], servers=[_server()], clients=[_python()])
        (cell,) = report.cells
        assert cell.status == "pass", (cell.status, cell.detail, cell.failures)
        assert report.ok, _why(report)

    def test_every_committed_scenario_holds(self) -> None:
        # The scenarios are the contract. If the reference itself does not
        # satisfy them, they are asserting something nobody implements.
        report = run_matrix(load_scenarios(SCENARIO_DIR), servers=[_server()], clients=[_python()])
        assert report.ok, _why(report)
        assert [cell.status for cell in report.cells] == ["pass"] * len(load_scenarios(SCENARIO_DIR))

    def test_the_registry_can_start_what_it_advertises(self, health_scenario: object) -> None:
        # A registry entry that points at nothing would report a language as
        # available and then error every cell in its row.
        found = available(REPO_ROOT, only=["python"])
        report = run_matrix([health_scenario], servers=found.servers, clients=found.clients)
        assert report.ok, _why(report)


class TestARepeatedStep:
    """`repeat` against the real driver, not against a stub of it."""

    def _scenario(self, tmp_path: Path) -> object:
        path = tmp_path / "900_repeated.json"
        path.write_text(
            json.dumps(
                {
                    "id": "900_repeated",
                    "title": "A step done three times observes three times",
                    "steps": [
                        {"id": "beat", "action": "health", "repeat": 3, "volatile": ["body.uptime_s"]},
                    ],
                    "expect": [
                        {"step": "beat.0", "path": "status", "equals": 200, "why": "the first call answers"},
                        {"step": "beat.1", "path": "status", "equals": 200, "why": "so does the second"},
                        {"step": "beat.2", "path": "status", "equals": 200, "why": "and so does the last"},
                    ],
                }
            )
        )
        return load_scenario(path)

    def test_each_repetition_is_recorded_under_its_own_id(self, tmp_path: Path) -> None:
        # The scenario asserts on all three repetitions by name, so a driver
        # that recorded only the last — or that recorded one observation under
        # the bare `beat` — leaves the other expectations pointing at nothing
        # and the cell fails. That is the assertion; nothing needs to reach
        # inside the cell to make it.
        report = run_matrix([self._scenario(tmp_path)], servers=[_server()], clients=[_python()])
        (cell,) = report.cells
        assert cell.status == "pass", cell.failures

    def test_a_repetition_that_diverges_is_caught(self, tmp_path: Path) -> None:
        # The divergence is in the middle repetition, which nothing asserts on.
        # Only the comparison against the reference cell can see it — and it
        # can only see it because each repetition kept its own observation.
        liar = _liar(tmp_path, "result['steps'][1]['fields']['body']['service'] = 'something-else'")
        report = run_matrix([self._scenario(tmp_path)], servers=[_server()], clients=[_python(), liar])
        divergent = next(cell for cell in report.cells if cell.client == "go")
        assert divergent.status == "fail"
        assert any(difference.path.startswith("beat.1") for difference in divergent.differences)


class TestItCatchesADivergence:
    def test_a_client_reporting_a_different_body_fails_even_though_the_server_is_fine(
        self, health_scenario: object, tmp_path: Path
    ) -> None:
        # Both cells satisfy every expectation the scenario wrote down — the
        # altered field is one nobody asserted on. Only the comparison against
        # the reference cell catches it, which is the whole argument for
        # having one.
        liar = _liar(tmp_path, "result['steps'][0]['fields']['body']['service'] = 'something-else'")
        report = run_matrix([health_scenario], servers=[_server()], clients=[_python(), liar])
        divergent = next(cell for cell in report.cells if cell.client == "go")
        assert divergent.status == "fail"
        assert any("service" in difference.path for difference in divergent.differences)
        assert not report.ok

    def test_a_field_one_side_omits_is_caught(self, health_scenario: object, tmp_path: Path) -> None:
        # A dropped field is the quietest divergence there is: every
        # expectation about the fields that remain still holds.
        liar = _liar(tmp_path, "result['steps'][0]['fields']['body'].pop('control_plane_backend')")
        report = run_matrix([health_scenario], servers=[_server()], clients=[_python(), liar])
        divergent = next(cell for cell in report.cells if cell.client == "go")
        assert divergent.status == "fail"
        assert not report.ok

    def test_a_volatile_field_may_differ_without_failing(self, health_scenario: object, tmp_path: Path) -> None:
        # uptime_s is declared volatile by the scenario, so a cell that saw a
        # different clock is not a cell that saw a different server.
        liar = _liar(tmp_path, "result['steps'][0]['fields']['body']['uptime_s'] = 999999.5")
        report = run_matrix([health_scenario], servers=[_server()], clients=[_python(), liar])
        assert report.ok

    def test_a_status_code_that_differs_is_caught(self, tmp_path: Path) -> None:
        refusals = next(one for one in load_scenarios(SCENARIO_DIR) if one.id == "002_session_authz")
        liar = _liar(tmp_path, "result['steps'][0]['fields']['status'] = 403")
        report = run_matrix([refusals], servers=[_server()], clients=[_python(), liar])
        divergent = next(cell for cell in report.cells if cell.client == "go")
        # This one the scenario *does* assert on, so it fails twice over —
        # once against the contract and once against the reference cell.
        assert divergent.status == "fail"
        assert divergent.failures or divergent.differences
