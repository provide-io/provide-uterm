#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Run the live matrix.

    PYTHONPATH=conformance/live python conformance/live/harness --list-drivers
    PYTHONPATH=conformance/live python conformance/live/harness
    PYTHONPATH=conformance/live python conformance/live/harness --scenario 002_session_authz --servers python
    PYTHONPATH=conformance/live python conformance/live/harness --scenario hosting_telnet

Every scenario runs with every client against every server, and then a session
of every connector type is used on every server (``hosting.json``), with the
harness as its browser.

Exits non-zero when any cell failed or errored, and also when less was asked
than the matrix has: a language whose driver cannot run and that was not left
out by ``--servers`` or ``--clients``, or a scenario that no client could run on
a server. A single cell that reported an unsupported capability does not fail the
run, but it is always printed: a silently skipped cell is how a matrix comes to
mean nothing.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Sequence

from harness.hosting import load_contract, run_hosting
from harness.matrix import MatrixReport, run_matrix
from harness.registry import LANGUAGES, REPO_ROOT, available
from harness.report import render
from harness.scenario import SCENARIO_DIR, load_scenarios


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="live-matrix", description="every client against every server")
    parser.add_argument("--scenario", action="append", help="run only this scenario id (repeatable)")
    parser.add_argument("--servers", nargs="*", choices=LANGUAGES, help="limit the server languages")
    parser.add_argument("--clients", nargs="*", choices=LANGUAGES, help="limit the client languages")
    parser.add_argument("--list-drivers", action="store_true", help="say what can run, and what cannot")
    parser.add_argument("--json", action="store_true", help="write the cells as JSON instead of a grid")
    args = parser.parse_args(argv)

    servers = available(REPO_ROOT, only=args.servers)
    clients = available(REPO_ROOT, only=args.clients)
    gaps = tuple(dict.fromkeys((*servers.gaps, *clients.gaps)))

    if args.list_drivers:
        return _list(servers, clients, gaps)

    scenarios = [
        scenario
        for scenario in load_scenarios(SCENARIO_DIR)
        if args.scenario is None or scenario.id in set(args.scenario)
    ]
    contract = [hosting for hosting in load_contract() if args.scenario is None or hosting.id in set(args.scenario)]
    if not scenarios and not contract:
        print("no scenarios matched", file=sys.stderr)
        return 2
    if not servers.servers or not clients.clients:
        print("nothing to run:\n  " + "\n  ".join(gaps), file=sys.stderr)
        return 2

    report = run_matrix(scenarios, servers=servers.servers, clients=clients.clients)
    # Not of the hosting cells, whose contract says why one is not asked.
    gaps += tuple(
        f"{scenario_id}: no client could run it on the {server} server" for scenario_id, server in report.unasked
    )
    report = MatrixReport((*report.cells, *run_hosting(contract, servers.servers)))
    if args.json:
        print(json.dumps([_as_json(cell) for cell in report.cells], indent=2))
    else:
        print(render(report, gaps=gaps))
    return 0 if report.ok and not gaps else 1


def _list(servers: object, clients: object, gaps: Sequence[str]) -> int:
    print("servers:", ", ".join(spec.language for spec in servers.servers) or "none")  # type: ignore[attr-defined]
    print("clients:", ", ".join(spec.language for spec in clients.clients) or "none")  # type: ignore[attr-defined]
    for gap in gaps:
        print("  not available:", gap)
    return 0


def _as_json(cell: object) -> dict[str, object]:
    return {
        "scenario_id": cell.scenario_id,  # type: ignore[attr-defined]
        "server": cell.server,  # type: ignore[attr-defined]
        "client": cell.client,  # type: ignore[attr-defined]
        "status": cell.status,  # type: ignore[attr-defined]
        "detail": cell.detail,  # type: ignore[attr-defined]
        "failures": [failure.message for failure in cell.failures],  # type: ignore[attr-defined]
        "differences": [  # type: ignore[attr-defined]
            {"path": one.path, "reference": one.left, "cell": one.right} for one in cell.differences
        ],
    }


if __name__ == "__main__":
    import runpy

    runpy.run_path(str(Path(__file__).resolve().parents[3] / "scripts" / "dev_token_isolation.py"))[
        "isolate_dev_token"
    ]()
    raise SystemExit(main())
