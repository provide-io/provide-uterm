#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The pages of a deployment with the frontend of this checkout, in workerd.

The frontend is built for the test, into a folder of its own, so that what an
earlier build left behind cannot stand in for a file that is missing.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urljoin

from cf_frontend_build import loaded_from_the_worker
from cf_jwt_harness import build_keypair, mint
from local_workerd import LocalWorkerd, local_workerd
from provide.uterm.cloudflare.ui.assets import MANIFEST
from test_session_lifecycle_security_scenarios import _jwks_server

REPO_ROOT = Path(__file__).resolve().parents[3]
PAGES = ["/", "/app/", "/app/connect"]
PAGES += [f"/app/{kind}/s1" for kind in ("session", "operator", "replay", "inspect")]
PAGES_OF_THE_BUILD = [f"{at}/{name}.html" for at in ("", "/assets") for name in ("hijack", "terminal", "vnc", "panels")]


def _build(folder: Path) -> None:
    """As ``npm run build:frontend`` does."""
    node = shutil.which("node")
    assert node is not None, "node is required to build the frontend"
    vite = REPO_ROOT / "node_modules/vite/bin/vite.js"
    for package in ("provide-uterm-frontend", "provide-uterm-app"):
        subprocess.run(
            [node, str(vite), "build", "--outDir", str(folder), "--logLevel", "error"],
            cwd=REPO_ROOT / "packages" / package,
            env={"PATH": os.environ["PATH"], "HOME": str(folder)},
            check=True,
        )
    shutil.copy(folder / ".vite/manifest.json", folder / MANIFEST)


def _get(worker: LocalWorkerd, path: str, token: str) -> tuple[int, str]:
    request = urllib.request.Request(urljoin(worker.origin, path), headers={"Authorization": f"Bearer {token}"})  # noqa: S310
    try:
        with urllib.request.urlopen(request, timeout=30) as answer:  # noqa: S310
            return answer.status, answer.read().decode()
    except urllib.error.HTTPError as refusal:
        return refusal.code, ""


def test_every_file_that_a_page_names_is_served(tmp_path: Path) -> None:
    _build(tmp_path)
    key, jwks = build_keypair()
    token = mint(key, subject="admin-1", roles=frozenset({"admin"}))
    with _jwks_server(jwks) as url, local_workerd(url, frontend=tmp_path) as worker:
        missing = {}
        for page in [*PAGES, *PAGES_OF_THE_BUILD]:
            status, html = _get(worker, page, token)
            assert status == 200, page
            named = [urljoin(page, name) for name in loaded_from_the_worker(html)]
            assert any(name.endswith(".js") for name in named), page
            missing |= {(page, name): got for name in named if (got := _get(worker, name, token)[0]) != 200}
        assert missing == {}
