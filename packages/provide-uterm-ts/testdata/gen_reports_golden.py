#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a server reports about its callers.

* ``denied_telemetry``: the event the telemetry webhook gets when ``principal``
  asks for ``path`` and is refused, whose ``timestamp`` is left out. It names the
  caller by the subject alone: a token's other claims stay here.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_reports_golden.py
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any
from unittest import mock

from fastapi import HTTPException
from starlette.requests import HTTPConnection

from provide.uterm.server.app.hub_authz import build_require_hub_route_authz
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.models import SessionDefinition

OUT = Path(__file__).with_name("reports_golden.json")

CALLER: dict[str, Any] = {
    "subject_id": "mallory",
    "tenant_id": "acme",
    "roles": ["viewer"],
    "scopes": ["session.read"],
    "claims": {"sub": "mallory", "email": "mallory@example.org", "jti": "token-1"},
}

DENIED_PATHS = [
    "/worker/private/disconnect_worker",
    "/worker/missing/hijack/acquire",
    "/worker/private/hijack/h1/snapshot",
    "/worker/private/hijack/acquire",
    "/worker/private/input_mode",
]


async def _denied(path: str) -> dict[str, Any]:
    sink = mock.AsyncMock()
    private = SessionDefinition(session_id="private", display_name="p", owner="carol", visibility="private")
    registry = mock.Mock(get_definition=mock.AsyncMock(side_effect={"private": private, "missing": None}.get))
    app = mock.Mock()
    app.state.uterm_hub = TermHub(telemetry_sink=sink)
    app.state.uterm_authz = AuthorizationService()
    principal = Principal(**{**CALLER, "roles": frozenset(CALLER["roles"]), "scopes": frozenset(CALLER["scopes"])})
    connection = HTTPConnection({"type": "http", "path": path, "app": app, "state": {"uterm_principal": principal}})
    try:
        await build_require_hub_route_authz(registry_getter=lambda: registry)(connection)
    except HTTPException as refused:
        (event,) = [call.args[0].model_dump() for call in sink.emit.await_args_list]
        del event["timestamp"]
        return {"path": path, "status": refused.status_code, "event": event}
    raise AssertionError(f"{path} was allowed")


def main() -> None:
    corpus = {
        "denied_telemetry": {
            "principal": CALLER,
            "cases": [asyncio.run(_denied(path)) for path in DENIED_PATHS],
        },
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
