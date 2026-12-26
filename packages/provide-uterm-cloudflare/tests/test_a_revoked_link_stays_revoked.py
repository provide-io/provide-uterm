#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session's object does not write the tokens back that somebody revoked.

The registry may answer with what it said up to a minute ago. The object writes
the status into the same entry that holds the digests of the tunnel's tokens, and
what it read then went along.
"""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any

import pytest
from cf_js_values import JsNull
from cf_session_doubles import Edge, Registry, Socket, _js, bearer, signed_in
from provide.uterm.cloudflare.api._tunnel_api import handle_tunnel_revoke_tokens, handle_tunnel_rotate_tokens
from provide.uterm.cloudflare.auth.jwt import Principal

from provide.uterm.tunnel.token_hash import hash_token

AGENT, SHARE = "the-token-of-the-agent", "the-token-of-the-share-link"
ADMIN = Principal(roles=("admin",), subject_id="an-admin")


class _LaggingRegistry(Registry):
    """What the object reads may be older than what the Worker wrote."""

    lags_behind: dict[str, str] | None = None

    async def get(self, key: str) -> str | JsNull:
        if self.lags_behind is None:
            return await super().get(key)
        return self.lags_behind.get(key, JsNull())


class _Tunnel:
    """A tunnel, and a Worker that manages it from somewhere else."""

    def __init__(self) -> None:
        entry = {
            "visibility": "private",
            "owner": "somebody",
            "worker_token_hash": hash_token(AGENT),
            "share_token_hash": hash_token(SHARE),
        }
        self.registry = _LaggingRegistry({"s1": entry})
        self.edge = Edge("s1", self.registry)
        self.reachable = True

    async def _to_the_object(self, request: Any) -> Any:
        if not self.reachable:
            raise RuntimeError("the object is overloaded")
        with _js(WebSocketPair=None):
            return await self.edge.runtime.fetch(request)

    async def change(self, handler: Any) -> dict[str, Any]:
        lags_behind = dict(self.registry.data)
        namespace = SimpleNamespace(
            idFromName=lambda name: name, get=lambda _name: SimpleNamespace(fetch=self._to_the_object)
        )
        env = SimpleNamespace(SESSION_REGISTRY=self.registry, SESSION_RUNTIME=namespace)
        answer = await handler(SimpleNamespace(url="https://uterm.example.test/api/tunnels/s1"), env, "s1", ADMIN)
        assert answer.status == 200
        self.registry.lags_behind = lags_behind
        return json.loads(answer.body)

    async def agent(self, token: str = AGENT) -> tuple[int, Socket]:
        return await self.edge.knock("/tunnel/s1", bearer(token))

    async def guest(self, token: str = SHARE) -> int:
        return (await self.edge.ask("/api/sessions/s1", headers={"cookie": f"uterm_tunnel_s1={token}"}))[0]

    @property
    def digests(self) -> list[str | None]:
        entry = self.registry.entry("s1") or {}
        return [entry["worker_token_hash"], entry["share_token_hash"]]


@pytest.mark.parametrize("sleeps", [False, True])
async def test_the_agents_leaving_does_not_bring_a_revoked_link_back(sleeps: bool) -> None:
    tunnel = _Tunnel()
    _, agent = await tunnel.agent()
    await tunnel.change(handle_tunnel_revoke_tokens)
    if sleeps:
        tunnel.edge.wake()
    await tunnel.edge.runtime.webSocketClose(agent, 1000, "")
    assert tunnel.digests == [None, None]

    tunnel.registry.lags_behind = None
    assert (await tunnel.guest(), (await tunnel.agent())[0]) == (401, 403)


async def test_a_link_that_is_revoked_ends_at_once() -> None:
    tunnel = _Tunnel()
    assert await tunnel.guest() == 200
    await tunnel.change(handle_tunnel_revoke_tokens)
    assert (await tunnel.guest(), (await tunnel.agent())[0]) == (401, 403)


async def test_the_status_is_written_once_the_registry_is_up_to_date() -> None:
    tunnel = _Tunnel()
    _, agent = await tunnel.agent()
    await tunnel.change(handle_tunnel_revoke_tokens)
    await tunnel.edge.runtime.webSocketClose(agent, 1000, "")
    assert (tunnel.registry.entry("s1") or {})["connected"] is True
    assert tunnel.edge.alarm is not None
    tunnel.registry.lags_behind = None
    tunnel.edge.wake()
    await tunnel.edge.runtime.alarm()
    assert (tunnel.registry.entry("s1") or {})["connected"] is False
    assert tunnel.digests == [None, None]


async def test_new_tokens_work_and_the_old_ones_do_not() -> None:
    tunnel = _Tunnel()
    _, agent = await tunnel.agent()
    worker_token = (await tunnel.change(handle_tunnel_rotate_tokens))["worker_token"]
    await tunnel.edge.runtime.webSocketClose(agent, 1000, "")
    assert (await tunnel.guest(), (await tunnel.agent())[0]) == (401, 403)
    tunnel.registry.lags_behind = None
    tunnel.edge.wake()
    assert (await tunnel.guest(), (await tunnel.agent(worker_token))[0]) == (401, 101)


async def test_tokens_are_revoked_when_the_object_does_not_answer(caplog: pytest.LogCaptureFixture) -> None:
    tunnel = _Tunnel()
    tunnel.reachable = False
    await tunnel.change(handle_tunnel_revoke_tokens)
    assert tunnel.digests == [None, None]
    assert "not told" in caplog.text


@pytest.mark.parametrize("headers", [{}, {"X-Provide-Uterm-Internal": "made-up"}, signed_in("admin")])
async def test_nobody_but_the_worker_tells_the_object(headers: dict[str, str]) -> None:
    tunnel = _Tunnel()
    path = "/_internal/tunnel-invite/s1/credentials"
    body = {"credentials_at": 9e9}
    assert (await tunnel.edge.ask(path, method="POST", body=body, headers=headers))[0] == 404
    assert await tunnel.guest() == 200


@pytest.mark.parametrize("body", [{}, {"credentials_at": "soon"}, None, []])
async def test_the_object_has_to_be_told_a_time(body: object) -> None:
    tunnel = _Tunnel()
    headers = {"X-Provide-Uterm-Internal": "worker-invite-redemption-v1"}
    path = "/_internal/tunnel-invite/s1/credentials"
    assert (await tunnel.edge.ask(path, method="POST", body=body, headers=headers))[0] == 404
    assert await tunnel.guest() == 200
