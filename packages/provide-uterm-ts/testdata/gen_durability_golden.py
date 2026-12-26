#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a server says that a restart takes.

``servers`` are one per ``backend`` of the control plane, each without and with
an SSH gateway. ``said`` is the body of ``GET {path}`` for whoever is signed in,
a viewer here, with its keys in the order that they are sent in.

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_durability_golden.py
"""

from __future__ import annotations

import json
import logging
import os
import tempfile
from pathlib import Path
from typing import Any

OUT = Path(__file__).with_name("durability_golden.json")
PATH = "/api/durability/capabilities"
KEYS = json.loads(OUT.with_name("gatewaypass_golden.json").read_text("utf-8"))["keys"]
VIEWER = {"x-uterm-principal": "vera", "x-uterm-role": "viewer"}


def _said(backend: str, gateway: bool, database: Path) -> Any:
    from starlette.testclient import TestClient

    from provide.uterm.server.app import create_server_app
    from provide.uterm.server.config import config_from_mapping

    settings = {
        "server": {"public_base_url": "https://uterm.example.com"},
        "auth": {
            "mode": "header",
            "header_mode_acknowledged": True,
            "worker_bearer_token": "w" * 40,
            "gateways": [{"id": "office", "public_key": KEYS["office"]["public_pem"]}] if gateway else [],
        },
        "control_plane": {"backend": backend, "database_url": str(database)},
        "sessions": [],
    }
    with TestClient(create_server_app(config_from_mapping(settings), api_only=True)) as client:
        answer = client.get(PATH, headers=VIEWER)
    assert answer.status_code == 200
    return answer.json()


def main(home: Path) -> None:
    logging.disable(logging.CRITICAL)
    servers = [
        {"backend": backend, "gateway": gateway, "said": _said(backend, gateway, home / f"{backend}-{gateway}.db")}
        for backend in ("memory", "sqlite")
        for gateway in (False, True)
    ]
    corpus = {"path": PATH, "servers": servers}
    OUT.write_text(json.dumps(corpus, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {OUT.name}: {len(servers)} servers")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        os.environ.update(
            HOME=directory,
            XDG_CACHE_HOME=directory,
            XDG_CONFIG_HOME=directory,
            UTERM_DEV_TOKEN_PATH=f"{directory}/token",
        )
        main(Path(directory))
