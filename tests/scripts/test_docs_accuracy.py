#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Regression cases for links and the documented Node route table."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import check_docs_accuracy as docs

sys.path.pop(0)


def test_links_after_repeated_fences_and_duplicate_headings(tmp_path: Path) -> None:
    source = tmp_path / "README.md"
    page = tmp_path / "other page.md"
    page.write_text("# First\n## Load & save\n## Load & save\n")
    anchors = {page: docs._extract_anchors(page.read_text())}
    example = "```md\n[ignored](missing.md)\n```\n"
    text = example * 2 + "[real](other%20page.md#load--save-1)\n[bad](other%20page.md#absent)"
    issues = docs._link_violations(source, text, anchors)
    assert len(issues) == 1
    assert "missing anchor #absent" in issues[0]


@pytest.mark.parametrize(
    "change",
    ["verb", "missing", "extra", "duplicate", "empty", "declaration", "registry", "operation", "socket", "mount"],
)
def test_route_drift(tmp_path: Path, change: str) -> None:
    src = tmp_path / "packages/provide-uterm-ts/src"
    (src / "server").mkdir(parents=True)
    (src / "api-routes").mkdir()
    (tmp_path / "docs/protocol").mkdir(parents=True)
    access = src / "server/route-access.test.ts"
    access.write_text(
        'const PUBLIC = ["GET /health"];\n'
        'const SHORT_LINK = ["GET /s/{id}"];\n'
        'const FILES = ["HEAD /assets/{*path}"];\n'
        'const GUARDED = ["GET /sessions", "GET /sessions/{id}",];\n'
        'const OF_GATEWAYS = ["POST /keys"];\n'
        'const SOCKETS = ["WS /ws/{id}"];\n'
    )
    registry = src / "api-routes/routes.ts"
    registry.write_text(
        'operation: "sessions.list", method: "GET", template: "/sessions",\n'
        'operation: "sessions.get", method: "GET", template: "/sessions/{id}",\n'
    )
    page = tmp_path / "docs/protocol/typescript.md"
    heading = "## Node route inventory\n"
    rows = (
        "| `GET /health` | — |\n"
        "| `GET /s/{id}` | — |\n"
        "| `HEAD /assets/{*path}` | — |\n"
        "| `GET /sessions` | `sessions.list` |\n"
        "| `GET /sessions/{id}` | `sessions.get` |\n"
        "| `POST /keys` | — |\n"
        "| `WS /ws/{id}` | — |\n"
    )
    page.write_text(heading + rows)
    assert docs._typescript_route_violations(tmp_path) == []
    if change == "declaration":
        access.write_text("")
    elif change == "registry":
        registry.write_text(registry.read_text().replace("GET", "PATCH"))
    elif change == "mount":
        access.write_text(access.read_text().replace("POST /keys", "POST /keys/new"))
    else:
        page.write_text(
            heading
            + {
                "verb": rows.replace("GET /sessions", "PATCH /sessions"),
                "missing": rows.split("\n", 1)[1],
                "extra": rows + "| `GET /other` | — |\n",
                "duplicate": rows + rows,
                "empty": "",
                "operation": rows.replace("sessions.list", "sessions.read"),
                "socket": rows.replace("WS /ws/{id}", "WS /socket/{id}"),
            }[change]
        )
    assert docs._typescript_route_violations(tmp_path)


@pytest.mark.parametrize("missing", ["api-routes/routes.ts", "server/route-access.test.ts", "guide"])
def test_missing_route_input_is_reported(tmp_path: Path, missing: str) -> None:
    src = tmp_path / "packages/provide-uterm-ts/src"
    paths = {
        "api-routes/routes.ts": src / "api-routes/routes.ts",
        "server/route-access.test.ts": src / "server/route-access.test.ts",
        "guide": tmp_path / "docs/protocol/typescript.md",
    }
    for key, path in paths.items():
        if key != missing:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("", encoding="utf-8")
    assert docs._typescript_route_violations(tmp_path) == [f"{paths[missing]}: missing Node route input"]
