#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A webhook is one session's. The next session under the same id reports nothing to it."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator
from typing import Any

import httpx2
import pytest
from fastapi import FastAPI

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.webhooks import WebhookManager

ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
SESSION = {"session_id": "s1", "connector_type": "shell", "auto_start": False}
HOOK = {"url": "https://93.184.216.34/hook"}


@pytest.fixture
def app() -> FastAPI:
    config = config_from_mapping({"auth": {"mode": "header", "header_mode_acknowledged": True}, "sessions": [SESSION]})
    config.auth.worker_bearer_token = "w" * 40
    return create_server_app(config, api_only=True)


@pytest.fixture
async def client(app: FastAPI) -> AsyncIterator[httpx2.AsyncClient]:
    transport = httpx2.ASGITransport(app=app)
    async with httpx2.AsyncClient(transport=transport, base_url="http://test", headers=ADMIN) as client:
        yield client
    await app.state.uterm_webhooks.shutdown()


async def _delete(client: httpx2.AsyncClient, how: str) -> None:
    if how == "delete":
        answer = await client.delete("/api/sessions/s1")
    else:
        answer = await client.request("DELETE", "/api/sessions", json={"filter": {}})
    assert answer.status_code == 200, answer.text


@pytest.mark.parametrize("how", ["delete", "bulk delete"])
async def test_it_goes_with_the_session(
    how: str, app: FastAPI, client: httpx2.AsyncClient, monkeypatch: pytest.MonkeyPatch
) -> None:
    delivered: list[dict[str, Any]] = []

    async def deliver(_manager: WebhookManager, _cfg: Any, event: dict[str, Any]) -> None:
        delivered.append(event)

    monkeypatch.setattr(WebhookManager, "_deliver", deliver)
    assert (await client.post("/api/sessions/s1/webhooks", json=HOOK)).status_code == 200
    kept = await app.state.uterm_webhooks.register("other", HOOK["url"])
    await asyncio.sleep(0)
    await _delete(client, how)
    assert (await client.post("/api/sessions", json=SESSION)).status_code == 200

    assert (await client.get("/api/sessions/s1/webhooks")).json()["webhooks"] == []
    hub = app.state.uterm_hub
    await hub._get("s1")
    await hub.append_event("s1", "snapshot", {"screen": "the next user's"})
    await asyncio.sleep(0.05)
    assert delivered == []
    assert app.state.uterm_webhooks.list_webhooks("other") == [kept]


@pytest.mark.parametrize("recreated", [False, True])
async def test_one_that_is_registered_while_the_session_goes_is_refused(
    recreated: bool, app: FastAPI, client: httpx2.AsyncClient, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Looking up the endpoint takes a while; the session it was asked for is gone after it."""
    manager = app.state.uterm_webhooks
    register = manager.register

    async def slowly(*args: Any, **options: Any) -> Any:
        await _delete(client, "delete")
        if recreated:
            assert (await client.post("/api/sessions", json=SESSION)).status_code == 200
        return await register(*args, **options)

    monkeypatch.setattr(manager, "register", slowly)
    answer = await client.post("/api/sessions/s1/webhooks", json=HOOK)
    assert (answer.status_code, answer.json()) == (404, {"detail": "unknown session: s1"})
    assert manager.list_webhooks("s1") == []
    assert manager._tasks == {}
