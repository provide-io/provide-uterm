#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who may register a worker with a hub.

A worker answers for its session: it reads what is typed there and decides what
everybody sees. A hub without a worker token used to let in anybody.
"""

from __future__ import annotations

from typing import Any

import pytest
from fastapi import FastAPI
from starlette.testclient import TestClient, WebSocketDenialResponse

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.token_hash import hash_token

_TOKEN = "worker-value-for-this-test"


@pytest.mark.parametrize(
    ("token", "allowed", "provided", "admitted"),
    [
        (None, False, "", False),
        (None, False, "anything", False),
        (None, True, "", True),
        (None, True, "anything", True),
        ("", False, "", False),
        ("  ", False, "", False),
        ("  ", False, "  ", False),
        (" ", True, "", True),
        (_TOKEN, False, _TOKEN, True),
        (_TOKEN, False, "", False),
        (_TOKEN, False, "\u00e9", False),
        # Allowing workers without a token does not open a hub that has one.
        (_TOKEN, True, "another", False),
        (_TOKEN, True, _TOKEN, True),
    ],
)
def test_who_is_admitted(token: str | None, allowed: bool, provided: str, admitted: bool) -> None:
    hub = TermHub(worker_token=token, allow_workers_without_token=allowed)
    assert hub.admits_worker(provided) is admitted
    assert hub.is_worker_token(provided) is (token == _TOKEN == provided)


def _connect(hub: TermHub, path: str, provided: str | None, tunnels: dict[str, Any] | None, *, refused: bool) -> None:
    registered: list[str] = []
    register_worker = hub.register_worker

    async def recorded(worker_id: str, *args: Any, **kwargs: Any) -> bool:
        registered.append(worker_id)
        return await register_worker(worker_id, *args, **kwargs)

    hub.register_worker = recorded  # type: ignore[method-assign]
    app = FastAPI()
    app.state.uterm_tunnel_tokens = tunnels or {}
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    headers = {} if provided is None else {"Authorization": f"Bearer {provided}"}
    with TestClient(app) as client:
        if refused:
            with pytest.raises(WebSocketDenialResponse) as answer:
                client.websocket_connect(path, headers=headers).__enter__()
            assert (answer.value.status_code, answer.value.json()) == (401, {"detail": "authentication required"})
        else:
            with client.websocket_connect(path, headers=headers):
                pass
    assert registered == ([] if refused else ["w1"])


def _refuses(hub: TermHub, path: str, provided: str | None, tunnels: dict[str, Any] | None = None) -> None:
    _connect(hub, path, provided, tunnels, refused=True)


def _admits(hub: TermHub, path: str, provided: str | None, tunnels: dict[str, Any] | None = None) -> None:
    _connect(hub, path, provided, tunnels, refused=False)


@pytest.mark.parametrize("path", ["/ws/worker/w1/term", "/tunnel/w1"])
def test_a_hub_without_a_token_admits_no_worker_unless_asked_to(path: str) -> None:
    _refuses(TermHub(), path, None)
    _refuses(TermHub(), path, "anything")
    _refuses(TermHub(worker_token=_TOKEN), path, None)
    _admits(TermHub(worker_token=_TOKEN), path, _TOKEN)
    _admits(TermHub(allow_workers_without_token=True), path, None)


def test_a_tunnel_with_a_token_of_its_own_wants_that_or_the_hubs() -> None:
    tunnels = {"w1": {"worker_token_hash": hash_token("the-tunnels-own")}}
    for hub in (TermHub(), TermHub(allow_workers_without_token=True), TermHub(worker_token=_TOKEN)):
        _refuses(hub, "/tunnel/w1", None, tunnels)
        _refuses(hub, "/tunnel/w1", "another", tunnels)
        _admits(hub, "/tunnel/w1", "the-tunnels-own", tunnels)
    _admits(TermHub(worker_token=_TOKEN), "/tunnel/w1", _TOKEN, tunnels)
