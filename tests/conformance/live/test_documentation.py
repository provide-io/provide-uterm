#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check the published matrix dimensions against the runnable contracts."""

from harness.hosting import load_contract
from harness.registry import CLIENT, REGISTRY, REPO_ROOT, SERVER
from harness.scenario import SCENARIO_DIR, load_scenarios


def test_documented_matrix_size() -> None:
    clients = sum(CLIENT in entry.roles for entry in REGISTRY)
    servers = sum(SERVER in entry.roles for entry in REGISTRY)
    scenarios = load_scenarios(SCENARIO_DIR)
    hosting = load_contract()
    pairs = clients * servers * len(scenarios)
    hosted = servers * len(hosting)
    assert pairs and hosted
    for file in ("docs/protocol-matrix.md", "conformance/live/README.md"):
        page = (REPO_ROOT / file).read_text(encoding="utf-8")
        assert f"{pairs} client/server cells" in page
        assert f"{hosted} hosting cells" in page
        assert f"{pairs + hosted} cells" in page
    comparison = (REPO_ROOT / "docs/protocol-matrix.md").read_text(encoding="utf-8")
    types = len({case.connector_type for case in hosting})
    assert "| Hosted session types |" + f" {types} |" * servers in comparison
    assert all(not case.not_hosted for case in hosting)
