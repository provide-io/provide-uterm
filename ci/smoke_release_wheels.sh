#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Run the installed server outside the source tree with only release wheels
# for the workspace packages. No port or external service is needed.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/uterm-wheels.XXXXXXXX")"
trap 'rm -rf "${work:?}"' EXIT
version="$(cat "$root/VERSION")"
# Constrain only third-party dependencies. The local wheels below are the
# sole source of workspace packages, independent of package index timing.
cd "$root"
uv export --frozen --all-packages --no-emit-workspace --no-dev --no-hashes \
    --output-file "$work/constraints.txt" >/dev/null
cd "$work"
uv venv --no-project --python "$(command -v python)" venv
uv pip install --python venv/bin/python --constraints constraints.txt \
    "$root"/dist/*.whl "provide-uterm-server[all]==$version"
uv pip check --python venv/bin/python

mkdir home
env -i PATH="$PWD/venv/bin:$PATH" HOME="$PWD/home" TMPDIR="$PWD" \
    XDG_CONFIG_HOME="$PWD/config" XDG_CACHE_HOME="$PWD/cache" UTERM_DEV_TOKEN_PATH="$PWD/home/token" \
    USER=uterm-test LOGNAME=uterm-test LANG=C.UTF-8 \
    venv/bin/python -IB - <<'PY'
from fastapi.testclient import TestClient
from provide.uterm.server import create_server_app, default_server_config

config = default_server_config()
config.sessions = []
with TestClient(create_server_app(config)) as client:
    ready = client.get("/readyz")
    ready.raise_for_status()
    if ready.json().get("status") != "ready":
        raise RuntimeError("Installed server did not become ready")
    base = config.ui.assets_path.rstrip("/")
    manifest = client.get(f"{base}/vite-manifest.json")
    manifest.raise_for_status()
    entry = manifest.json()["src/main.tsx"]
    for path in ("terminal.html", "hijack.html", entry["file"], *entry["css"]):
        asset = client.get(f"{base}/{path}")
        asset.raise_for_status()
        if not asset.content:
            raise RuntimeError(f"Empty packaged asset {path}")
print("Installed server ready with bundled terminal pages, script and styles")
PY
