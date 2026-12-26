#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a server reports about its callers.

* ``denied_telemetry``: the event the telemetry webhook gets when ``principal``
  asks for ``path`` and is refused, whose ``timestamp`` is left out. It names the
  caller by the subject alone: a token's other claims stay here.
* ``webhook_lifetime``: a webhook on session ``s1``, for which ``meanwhile``
  happens while the request to register it (or, for ``after``, the next event)
  is under way. ``registered`` is the answer's status, ``listed`` how many the
  session of that name has in the end, and ``delivered`` the screens that reached
  its endpoint when that session shows ``the next user's``. A webhook is its
  session's, and not the next one's that takes the id.
* ``owner_changes``: the audit ``records`` of an admin's PATCH with ``body`` on
  session ``s1``, whose owner is ``ada``. ``source_ip`` is left out.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_reports_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

import httpx2
from fastapi import HTTPException
from starlette.requests import HTTPConnection

from provide.uterm.server.app import create_server_app
from provide.uterm.server.app.hub_authz import build_require_hub_route_authz
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.models import SessionDefinition
from provide.uterm.server.routes import sessions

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
    "/worker/private/hijack/00000000-0000-4000-8000-000000000000/snapshot",
    "/worker/private/hijack/acquire",
    "/worker/private/input_mode",
]


async def _denied(path: str) -> dict[str, Any]:
    sink = mock.AsyncMock()
    private = SessionDefinition(
        session_id="private", display_name="p", owner="carol", visibility="private", tenant_id="acme"
    )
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


ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
SESSION = {"session_id": "s1", "connector_type": "shell", "auto_start": False}
# (what happens, during the registration or after it).
WEBHOOK_LIVES: list[tuple[list[str], str]] = [
    ([], "after"),
    (["delete"], "after"),
    (["delete", "create"], "after"),
    (["delete all", "create"], "after"),
    (["delete"], "during"),
    (["delete", "create"], "during"),
]


async def _webhook_life(meanwhile: list[str], when: str) -> dict[str, Any]:
    config = config_from_mapping({"auth": {"mode": "header", "header_mode_acknowledged": True}, "sessions": [SESSION]})
    config.auth.worker_bearer_token = "w" * 40
    app = create_server_app(config, api_only=True)
    manager = app.state.uterm_webhooks
    delivered: list[str] = []

    async def deliver(_cfg: Any, event: dict[str, Any]) -> None:
        delivered.append(event["data"]["screen"])

    async with httpx2.AsyncClient(
        transport=httpx2.ASGITransport(app=app), base_url="http://server", headers=ADMIN
    ) as client:

        async def happen() -> None:
            for step in meanwhile:
                if step == "delete":
                    answer = await client.delete("/api/sessions/s1")
                elif step == "delete all":
                    answer = await client.request("DELETE", "/api/sessions", json={"filter": {}})
                else:
                    answer = await client.post("/api/sessions", json=SESSION)
                assert answer.status_code == 200, answer.text

        register = manager.register

        async def slowly(*args: Any, **options: Any) -> Any:
            if when == "during":
                await happen()
            return await register(*args, **options)

        with (
            mock.patch.object(manager, "register", slowly),
            mock.patch.object(manager, "_deliver", deliver),
        ):
            hook = {"url": "https://93.184.216.34/hook", "event_types": ["snapshot"]}
            answer = await client.post("/api/sessions/s1/webhooks", json=hook)
            await asyncio.sleep(0)
            if when == "after":
                await happen()
            await app.state.uterm_hub._get("s1")
            await app.state.uterm_hub.append_event("s1", "snapshot", {"screen": "the next user's"})
            await asyncio.sleep(0.05)
        listed = len(manager.list_webhooks("s1"))
    await manager.shutdown()
    return {
        "meanwhile": meanwhile,
        "when": when,
        "registered": answer.status_code,
        "listed": listed,
        "delivered": delivered,
    }


OWNER_CHANGES: list[dict[str, Any]] = [
    {"owner": "eve"},
    {"owner": None},
    {"owner": "eve", "display_name": "x"},
    {"owner": "ada"},
    {"owner": 5},
    {"owner": "eve", "visibility": "secret"},
    {"display_name": "x"},
]


async def _owner_change(body: dict[str, Any]) -> dict[str, Any]:
    config = config_from_mapping(
        {"auth": {"mode": "header", "header_mode_acknowledged": True}, "sessions": [{**SESSION, "owner": "ada"}]}
    )
    config.auth.worker_bearer_token = "w" * 40
    app = create_server_app(config, api_only=True)
    records: list[dict[str, Any]] = []

    def record(action: str, *, source_ip: str, **fields: Any) -> None:
        records.append({"action": action, **fields})

    transport = httpx2.ASGITransport(app=app)
    async with httpx2.AsyncClient(transport=transport, base_url="http://server", headers=ADMIN) as client:
        with mock.patch.object(sessions, "audit_event", record):
            answer = await client.patch("/api/sessions/s1", json=body)
    return {"body": body, "status": answer.status_code, "records": records}


def _corpus() -> dict[str, Any]:
    return {
        "denied_telemetry": {
            "principal": CALLER,
            "cases": [asyncio.run(_denied(path)) for path in DENIED_PATHS],
        },
        "webhook_lifetime": [asyncio.run(_webhook_life(*life)) for life in WEBHOOK_LIVES],
        "owner_changes": [asyncio.run(_owner_change(body)) for body in OWNER_CHANGES],
    }


def main() -> None:
    with tempfile.TemporaryDirectory() as home:
        # The server writes under these; it must never find the operator's own.
        isolated = {
            "HOME": home,
            "XDG_CACHE_HOME": f"{home}/cache",
            "XDG_CONFIG_HOME": f"{home}/config",
            "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token",
        }
        with mock.patch.dict(os.environ, isolated):
            corpus = _corpus()
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
