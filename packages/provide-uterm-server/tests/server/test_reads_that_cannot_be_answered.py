#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A read that nobody can answer now says so: the output policy fails, or too many watch already.

Neither is a fault of the server's code, which is what a 500 tells.
"""

from __future__ import annotations

from collections.abc import Iterator
from contextlib import AsyncExitStack
from pathlib import Path
from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server import app as server_app
from provide.uterm.server.bridge.hub.ext import RedactionRule
from provide.uterm.server.config import config_from_mapping

_POLICY = {"detail": "output policy unavailable"}
_WATCHERS = {"detail": "too many watchers of this session"}


class _Policy:
    async def get_redaction_rules(self, _context: Any) -> list[RedactionRule]:
        raise ConnectionError("no answer from http://policy.example/secret")


@pytest.fixture
def client(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Iterator[TestClient]:
    monkeypatch.setattr(server_app, "_validate_frontend_assets", lambda *_a, **_k: None)
    config = config_from_mapping(
        {
            "auth": {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40},
            "sessions": [{"session_id": "s1", "connector_type": "shell", "auto_start": False}],
            "recording": {"directory": str(tmp_path)},
        }
    )
    with TestClient(server_app.create_server_app(config), raise_server_exceptions=False) as client:
        client.headers.update({"x-uterm-principal": "admin1", "x-uterm-role": "admin"})
        yield client


def _hub(client: TestClient) -> Any:
    return client.app.state.uterm_hub  # type: ignore[attr-defined]


def _screen(client: TestClient) -> str:
    """Give the session a worker, a screen and a lease; the id of the lease."""

    class _Worker:
        async def send_text(self, _text: str) -> None:
            """Take it."""

    async def arrange() -> None:
        hub = _hub(client)
        await hub.register_worker("s1", _Worker())
        await hub.commit_snapshot_event("s1", {"type": "snapshot", "screen": "$ hunter2", "ts": 1.0})

    client.portal.call(arrange)  # type: ignore[union-attr]
    lease = client.post("/worker/s1/hijack/acquire", json={"owner": "me", "lease_s": 60})
    assert lease.status_code == 200, lease.text
    return str(lease.json()["hijack_id"])


def test_a_failing_output_policy_is_unavailable_and_shows_nothing(client: TestClient) -> None:
    lease = _screen(client)
    _hub(client)._output_policy_gate = _Policy()
    for path in (
        "/api/sessions/s1/snapshot",
        "/api/sessions/s1/events",
        f"/worker/s1/hijack/{lease}/snapshot",
        f"/worker/s1/hijack/{lease}/events",
    ):
        answer = client.get(path)
        assert (answer.status_code, answer.json()) == (503, _POLICY), path


def test_a_policy_that_fails_while_the_session_is_watched(client: TestClient) -> None:
    _screen(client)
    hub = _hub(client)
    hub._output_policy_gate = _Policy()
    watch = hub.event_bus.watch

    def and_say_something(session_id: str, **kwargs: Any) -> Any:
        async def said() -> None:
            await hub.append_event(session_id, "term", {"data": "hunter2"})

        return _Then(watch(session_id, **kwargs), said)

    hub.event_bus.watch = and_say_something
    answer = client.get("/api/sessions/s1/events/watch", params={"timeout_ms": 5000})
    assert (answer.status_code, answer.json()) == (503, _POLICY)


class _Then:
    """A context manager after whose entry something happens."""

    def __init__(self, inner: Any, then: Any) -> None:
        self._inner, self._then = inner, then

    async def __aenter__(self) -> Any:
        entered = await self._inner.__aenter__()
        await self._then()
        return entered

    async def __aexit__(self, *exc: object) -> Any:
        return await self._inner.__aexit__(*exc)


def test_one_watcher_too_many(client: TestClient) -> None:
    bus = _hub(client).event_bus
    bus._max_subscribers_per_worker = 2
    others = AsyncExitStack()

    async def fill() -> None:
        for _ in range(2):
            await others.enter_async_context(bus.watch("s1"))

    client.portal.call(fill)  # type: ignore[union-attr]
    for path in ("events/watch?timeout_ms=100", "events/stream"):
        answer = client.get(f"/api/sessions/s1/{path}")
        assert (answer.status_code, answer.json()) == (429, _WATCHERS), path
    # A webhook reads the session the same way: it is not registered to stay silent.
    hook = client.post("/api/sessions/s1/webhooks", json={"url": "https://8.8.8.8/hook"})
    assert (hook.status_code, hook.json()) == (429, _WATCHERS)
    assert client.get("/api/sessions/s1/webhooks").json() == {"webhooks": []}

    client.portal.call(others.aclose)  # type: ignore[union-attr]
    assert client.get("/api/sessions/s1/events/watch?timeout_ms=100").status_code == 200
