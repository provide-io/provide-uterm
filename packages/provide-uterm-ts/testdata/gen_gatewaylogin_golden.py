#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for logging in through an SSH gateway.

The design is ``docs/ard-ssh-gateway-login.md``.

* ``startup``: whether a server with this ``config`` starts, all else at its
  defaults; ``error`` is null when it does. ``moved`` is one started with ``--host`` or
  ``--port``, which puts an address together in place of the one written out. The
  gateways are those of ``gatewaypass``.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_gatewaylogin_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from provide.uterm.server.app.gateways import _validate_gateways
from provide.uterm.server.config import config_from_mapping

OUT = Path(__file__).resolve().parent / "gatewaylogin_golden.json"

KEYS = json.loads(OUT.with_name("gatewaypass_golden.json").read_text("utf-8"))["keys"]
PUBLIC = "https://uterm.example.com"
OFFICE = {"id": "office", "public_key": KEYS["office"]["public_pem"]}
ON_DISK = {"backend": "sqlite", "database_url": "sqlite:////var/lib/uterm/control.db"}


def startup_case(
    name: str,
    *,
    host: str = "127.0.0.1",
    url: str | None = PUBLIC,
    plane: dict[str, Any] | None = None,
    gateways: bool = True,
    moved: bool = False,
) -> dict[str, Any]:
    config = {
        "server": {"host": host} | ({} if url is None else {"public_base_url": url}),
        "auth": {"gateways": [OFFICE] if gateways else []},
        "control_plane": plane or {},
    }
    read = config_from_mapping(config)
    if moved:
        read.server.assume_public_base_url(read.server.public_base_url)
    try:
        _validate_gateways(read)
    except ValueError as exc:
        error: str | None = str(exc)
    else:
        error = None
    return {"name": name, "config": config, "moved": moved, "error": error}


def startup() -> list[dict[str, Any]]:
    everywhere = "0.0.0.0"
    return [
        startup_case("on loopback, in memory"),
        startup_case("everywhere, on disk", host=everywhere, plane=ON_DISK),
        startup_case("everywhere, on disk by its path", host=everywhere, plane=ON_DISK | {"database_url": "/var/lib/uterm.db"}),
        startup_case("everywhere, in memory", host=everywhere),
        *(
            startup_case(f"everywhere, in SQLite that is no file: {url}", host=everywhere, plane=ON_DISK | {"database_url": url})
            for url in (":memory:", "sqlite://", "sqlite:///:memory:")
        ),
        startup_case("on one address of its own, in memory", host="192.0.2.1"),
        startup_case("on localhost, in memory", host="LOCALHOST"),
        startup_case("no address", url=None),
        startup_case("an empty address", url=""),
        startup_case("the address it would have made up, written out", url="http://127.0.0.1:8780"),
        startup_case("an address the command line replaced", moved=True),
        startup_case("http", url="http://uterm.example.com"),
        startup_case("http to localhost", url="http://localhost:8780"),
        startup_case("http to an IPv6 loopback", url="http://[::1]:8780/"),
        startup_case("http to another loopback address", url="http://127.0.0.2:8780"),
        startup_case("an address with a path", url=f"{PUBLIC}/uterm/"),
        startup_case("an address with a user", url="https://user:secret@uterm.example.com"),
        startup_case("an address that is none", url="uterm.example.com"),
        startup_case("no gateway, nothing asked", host=everywhere, url=None, gateways=False),
    ]  # fmt: skip


def main() -> None:
    corpus = {"startup": startup()}
    OUT.write_text(json.dumps(corpus, indent=1, ensure_ascii=True) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
