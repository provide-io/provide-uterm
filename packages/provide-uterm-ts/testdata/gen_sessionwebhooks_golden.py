#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for which events a session's webhook gets.

* ``event_types``: the answer to ``POST /api/sessions/s1/webhooks`` for each value
  of ``event_types`` (absent from a body without it). A webhook that no event can
  ever reach is refused.
* ``lives``: a webhook registered for ``event_types`` (null for all), and then the
  ``steps``: a worker that connects, the text it shows, its disconnect, the end of
  the session. ``delivered`` is the screens that were posted, in order, and
  ``listed`` whether the webhook is still there. **It belongs to the session and
  not to the worker**, so it goes on with the session's next one, and what the
  next one shows while the last one's events are still being sent is not lost.
  Where ``register`` is a step the webhook is registered there, and what follows
  does so as soon as the answer has come: **it hears all that happens from its
  answer on**.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_sessionwebhooks_golden.py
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

OUT = Path(__file__).with_name("sessionwebhooks_golden.json")
ADMIN = {"X-Uterm-Principal": "root", "X-Uterm-Role": "admin"}
HOOK = {"url": "https://93.184.216.34/hook"}
HOOKS = "/api/sessions/s1/webhooks"

EVENT_TYPES: list[Any] = [
    None,
    ["snapshot"],
    ["snapshot", "term"],
    ["snapshot", "snapshot"],
    ["no_such_event"],
    [],
    [""],
    ["snapshot", ""],
    [7],
    ["snapshot", None],
    [["snapshot"]],
    [{}],
    "snapshot",
    {},
    7,
]

LIVES: list[tuple[str, list[str] | None, list[str]]] = [
    ("one worker", ["snapshot"], ["connect", "show a", "show b"]),
    ("two workers, one after the other", ["snapshot"], ["connect", "show a", "disconnect", "connect", "show b"]),
    ("three workers", None, ["connect", "show a", "disconnect", "connect", "disconnect", "connect", "show b"]),
    ("a worker that is told to go", ["snapshot"], ["connect", "show a", "kick", "connect", "show b"]),
    ("a worker that takes over", ["snapshot"], ["connect", "show a", "connect", "show b"]),
    ("no worker yet", ["snapshot"], ["wait"]),
    ("the second one shows something at once", ["snapshot"], ["connect", "show a", "disconnect at once", "show b"]),
    ("another type of event", ["term"], ["connect", "show a", "disconnect", "connect", "show b"]),
    ("registered while the worker shows something", ["snapshot"], ["connect", "show a", "register", "show b"]),
    ("the session is deleted", ["snapshot"], ["connect", "show a", "disconnect", "delete"]),
]


def _app(home: str) -> Any:
    from provide.uterm.server.app import create_server_app
    from provide.uterm.server.config import config_from_mapping

    auth = {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40}
    session = {"session_id": "s1", "connector_type": "shell", "auto_start": False}
    config = config_from_mapping({"auth": auth, "sessions": [session]})
    config.recording.directory = Path(home) / "recordings"
    config.profiles.directory = Path(home) / "profiles"
    return create_server_app(config, api_only=True)


def _client(app: Any) -> httpx2.AsyncClient:
    transport = httpx2.ASGITransport(app=app)
    return httpx2.AsyncClient(transport=transport, base_url="http://test", headers=ADMIN)


async def _settle() -> None:
    for _ in range(20):
        await asyncio.sleep(0)


async def _registration(home: str, event_types: Any) -> dict[str, Any]:
    app = _app(home)
    body = HOOK if event_types is None else {**HOOK, "event_types": event_types}
    async with _client(app) as client:
        answer = await client.post(HOOKS, json=body)
        listed = len((await client.get(HOOKS)).json()["webhooks"])
    await app.state.uterm_webhooks.shutdown()
    said = {"detail": answer.json()["detail"]} if "detail" in answer.json() else {}
    return {"event_types": event_types, "status": answer.status_code, **said, "listed": listed}


async def _life(home: str, name: str, event_types: list[str] | None, steps: list[str]) -> dict[str, Any]:
    from provide.uterm.server.webhooks import WebhookManager

    app = _app(home)
    hub = app.state.uterm_hub
    delivered: list[str] = []
    worker: Any = None

    async def deliver(_manager: Any, _cfg: Any, event: dict[str, Any]) -> None:
        if event["type"] == "snapshot":
            delivered.append(event["data"]["screen"])

    async with _client(app) as client:
        with mock.patch.object(WebhookManager, "_deliver", deliver):
            body = HOOK if event_types is None else {**HOOK, "event_types": event_types}
            if "register" not in steps:
                (await client.post(HOOKS, json=body)).raise_for_status()
                await _settle()
            for step in steps:
                if step == "register":
                    (await client.post(HOOKS, json=body)).raise_for_status()
                    continue
                if step == "connect":
                    worker = mock.AsyncMock()
                    await hub.register_worker("s1", worker)
                elif step.startswith("show "):
                    await hub.append_event("s1", "snapshot", {"screen": step.removeprefix("show ")})
                elif step == "disconnect":
                    await hub.deregister_worker("s1", worker)
                elif step == "disconnect at once":
                    # Nothing that waits comes between the two workers.
                    old, worker = worker, mock.AsyncMock()
                    await hub.deregister_worker("s1", old)
                    await hub.register_worker("s1", worker)
                    continue
                elif step == "kick":
                    await hub.disconnect_worker("s1")
                elif step == "delete":
                    (await client.delete("/api/sessions/s1")).raise_for_status()
                await _settle()
            listed = bool(app.state.uterm_webhooks.list_webhooks("s1"))
            await app.state.uterm_webhooks.shutdown()
    return {"name": name, "event_types": event_types, "steps": steps, "delivered": delivered, "listed": listed}


async def _corpus(home: str) -> dict[str, Any]:
    return {
        "event_types": [await _registration(home, value) for value in EVENT_TYPES],
        "lives": [await _life(home, *life) for life in LIVES],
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
            corpus = asyncio.run(_corpus(home))
    OUT.write_text(json.dumps(corpus, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
