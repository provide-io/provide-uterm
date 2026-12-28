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


@pytest.mark.parametrize("change", ["verb", "missing", "extra", "duplicate", "empty", "declaration"])
def test_route_drift(tmp_path: Path, change: str) -> None:
    src = tmp_path / "packages/provide-uterm-ts/src"
    (src / "server").mkdir(parents=True)
    (src / "api-routes").mkdir()
    (tmp_path / "docs").mkdir()
    app = src / "server/app.ts"
    app.write_text('const SERVED_CAPABILITIES = ["sessions.list", "sessions.get"];')
    (src / "api-routes/routes.ts").write_text(
        'operation: "sessions.list", method: "GET", template: "/sessions",\n'
        'operation: "sessions.get", method: "GET", template: "/sessions/{id}",\n'
    )
    page = tmp_path / "docs/protocol-matrix.md"
    heading = "## TypeScript runtime status\n"
    first = "| `sessions.list` | `GET /sessions` |\n"
    second = "| `sessions.get` | `GET /sessions/{id}` |\n"
    page.write_text(heading + first + second)
    assert docs._typescript_route_violations(tmp_path) == []
    if change == "declaration":
        app.write_text("")
    else:
        page.write_text(
            heading
            + {
                "verb": first + second.replace("GET", "PATCH"),
                "missing": first,
                "extra": first + second + "| `other` | `GET /other` |\n",
                "duplicate": first + first + second,
                "empty": "",
            }[change]
        )
    assert docs._typescript_route_violations(tmp_path)
