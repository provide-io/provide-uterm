#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The pages load the files that the build of the frontend made.

The build puts a digest into the name of every file and writes the names into
its manifest. Nothing is built here: the build is made up, with other names
each time, and the sources say what the real one is called.
"""

from __future__ import annotations

import json
import re
from pathlib import Path
from unittest.mock import patch

import pytest
from cf_frontend_build import loaded_from_the_worker, write_build
from provide.uterm.cloudflare.entry.spa import _spa_response
from provide.uterm.cloudflare.ui import assets
from test_entry_unit_part2 import _make_default, _req

from provide.uterm.server import ui

REPO_ROOT = Path(__file__).resolve().parents[3]
PAGES = ["/", "/app", "/app/", "/app/connect"]
PAGES += [f"/app/{kind}/s1" for kind in ("session", "operator", "replay", "inspect")]


@pytest.fixture
def deployed(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The folder that the deployment has the frontend in, and nothing yet in it."""
    monkeypatch.setattr(assets, "_folders", lambda: iter([tmp_path]))
    return tmp_path


@pytest.mark.parametrize("path", PAGES)
async def test_every_file_that_a_page_names_is_there(deployed: Path, path: str) -> None:
    entry = write_build(deployed)
    worker = _make_default()
    page = await worker.fetch(_req(path))
    assert page.status == 200
    named = loaded_from_the_worker(page.body)
    assert sorted(named) == sorted(f"/assets/{name}" for name in [entry["file"], *entry["css"]])
    for name in named:
        file = await worker.fetch(_req(name))
        assert (file.status, file.body) == (200, f"/* {name.removeprefix('/assets/')} */")


def test_a_page_loads_the_files_as_the_server_does(deployed: Path) -> None:
    manifest = {assets.APPLICATION: write_build(deployed)}
    with patch.object(ui, "_read_vite_manifest", return_value=manifest):
        server = ui._vite_entry_tags("/assets")
    page = _spa_response("dashboard").body
    for tag in re.findall(r"<link[^>]*>|<script.*?</script>", server):
        assert tag in page


def test_an_application_without_styles_has_none(deployed: Path) -> None:
    manifest = {assets.APPLICATION: {"file": "assets/main-1.js"}}
    (deployed / assets.MANIFEST).write_text(json.dumps(manifest), encoding="utf-8")
    assert loaded_from_the_worker(_spa_response("dashboard").body) == ["/assets/assets/main-1.js"]


@pytest.mark.parametrize(
    "manifest",
    [
        None,
        "not JSON",
        "[]",
        "{}",
        json.dumps({assets.APPLICATION: None}),
        json.dumps({assets.APPLICATION: {"css": ["assets/main-1.css"]}}),
    ],
)
async def test_there_is_no_page_without_a_build(deployed: Path, manifest: str | None) -> None:
    if manifest is not None:
        (deployed / assets.MANIFEST).write_text(manifest, encoding="utf-8")
    answer = await _make_default().fetch(_req("/app"))
    assert (answer.status, json.loads(answer.body)) == (503, {"error": "frontend_unavailable"})


def test_the_build_calls_them_so() -> None:
    config = (REPO_ROOT / "packages/provide-uterm-app/vite.config.ts").read_text(encoding="utf-8")
    assert re.findall(r'input: "([^"]+)"', config) == [assets.APPLICATION]
    assert (REPO_ROOT / "packages/provide-uterm-app" / assets.APPLICATION).is_file()
    publish = (REPO_ROOT / "scripts/publish-frontend-manifest.mjs").read_text(encoding="utf-8")
    assert re.findall(r'dest = resolve\(frontendDir, "([^"]+)"\)', publish) == [assets.MANIFEST]


async def test_a_page_of_the_build_finds_its_files_wherever_it_is_served(deployed: Path) -> None:
    """Such a page names them relative to itself."""
    entry = write_build(deployed)
    name = str(entry["file"])
    worker = _make_default()
    for address in (f"/assets/{name}", f"/{name}", f"/assets/assets/{name.removeprefix('assets/')}"):
        assert (await worker.fetch(_req(address))).body == f"/* {name} */"
    assert (await worker.fetch(_req("/assets/nothing.js"))).status == 404
