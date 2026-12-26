#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whoever may not come in is turned away by the Worker.

Every name is a Durable Object of its own, that is billed and has a database
as soon as it is asked anything. So nobody gets through to one who has not
shown the Worker something that lets him in, and an object that does turn
somebody away writes nothing down.
"""

from __future__ import annotations

import time
from types import SimpleNamespace
from typing import Any

import pytest
from cf_session_doubles import (
    WORKER_BEARER,
    Edge,
    Registry,
    bearer,
    for_everybody,
    request,
    signed_in,
)
from cf_tokens import JWKS_URL
from provide.uterm.cloudflare.entry import Default

from provide.uterm.tunnel.token_hash import hash_token

UPGRADE = {"Upgrade": "websocket"}
AGENT_PATHS = ("/ws/worker/s1/term", "/ws/raw/s1/term", "/tunnel/s1")
PERSON_PATHS = ("/ws/browser/s1/term", "/worker/s1/hijack/acquire", "/worker/s1/input_mode")


class Front:
    """The Worker before an object that only notes that it was asked."""

    def __init__(self, registry: Registry | None = None) -> None:
        self.woken: list[str] = []
        self.worker = Default(
            None,
            SimpleNamespace(
                AUTH_MODE="jwt",
                JWT_JWKS_URL=JWKS_URL,
                WORKER_BEARER_TOKEN=WORKER_BEARER,
                SESSION_REGISTRY=registry if registry is not None else Registry(),
                SESSION_RUNTIME=SimpleNamespace(idFromName=lambda name: name, get=self._object),
            ),
        )

    def _object(self, name: str) -> Any:
        async def fetch(_request: Any) -> Any:
            self.woken.append(name)
            return SimpleNamespace(status=101, headers={})

        return SimpleNamespace(fetch=fetch)

    async def ask(self, path: str, headers: dict[str, str], method: str = "GET") -> int:
        response: Any = await self.worker.fetch(request(path, method=method, headers=headers))
        return int(response.status)


def _tunnel(**fields: Any) -> Registry:
    return Registry(
        {
            "s1": {
                "visibility": "private",
                "worker_token_hash": hash_token("agent"),
                "share_token_hash": hash_token("guest"),
                "control_token_hash": hash_token("driver"),
                **fields,
            }
        }
    )


def _cookie(token: str) -> dict[str, str]:
    return {"cookie": f"uterm_tunnel_s1={token}"}


@pytest.mark.parametrize("path", AGENT_PATHS)
@pytest.mark.parametrize("headers", [{}, bearer("made-up"), signed_in("admin")], ids=["nothing", "made up", "a person"])
async def test_an_agent_without_the_workers_token_wakes_nothing(path: str, headers: dict[str, str]) -> None:
    for registry in (Registry(), _tunnel()):
        front = Front(registry)
        assert await front.ask(path, {**UPGRADE, **headers}) == 403
        assert front.woken == []


@pytest.mark.parametrize("path", AGENT_PATHS)
async def test_an_agent_with_it_gets_through(path: str) -> None:
    front = Front(_tunnel())
    for token in (WORKER_BEARER, "agent"):
        assert await front.ask(path, {**UPGRADE, **bearer(token)}) == 101
    assert front.woken == ["s1", "s1"]


async def test_the_object_decides_while_the_registry_cannot_be_read() -> None:
    registry = _tunnel()
    registry.fails = True
    front = Front(registry)
    assert await front.ask("/tunnel/s1", {**UPGRADE, **bearer("agent")}) == 101


@pytest.mark.parametrize("path", [*AGENT_PATHS, *PERSON_PATHS])
@pytest.mark.parametrize("headers", [{}, bearer("made-up"), _cookie("made-up")], ids=["nothing", "token", "cookie"])
async def test_a_person_who_did_not_sign_in_wakes_nothing(path: str, headers: dict[str, str]) -> None:
    front = Front(_tunnel())
    assert await front.ask(path, headers) == 401
    assert front.woken == []


@pytest.mark.parametrize("headers", [signed_in("viewer"), _cookie("guest"), _cookie("driver")])
async def test_a_person_who_did_or_was_invited_gets_through(headers: dict[str, str]) -> None:
    front = Front(_tunnel())
    assert await front.ask("/ws/browser/s1/term", {**UPGRADE, **headers}) == 101


async def test_a_guest_whose_time_is_up_wakes_nothing() -> None:
    front = Front(_tunnel(expires_at=time.time() - 1))
    assert await front.ask("/ws/browser/s1/term", {**UPGRADE, **_cookie("guest")}) == 401
    assert await front.ask("/api/sessions/s1", _cookie("guest")) == 401
    assert front.woken == []


@pytest.mark.parametrize("token", ["guest", "driver"])
async def test_a_guest_may_ask_how_the_session_is(token: str) -> None:
    front = Front(_tunnel())
    assert await front.ask("/api/sessions/s1", _cookie(token)) == 101
    assert front.woken == ["s1"]


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("GET", "/api/sessions/s1/events"),
        ("GET", "/api/sessions/s1/recording/download"),
        ("DELETE", "/api/sessions/s1"),
        ("GET", "/api/sessions/s2"),
        ("GET", "/api/sessions"),
    ],
)
async def test_a_guest_who_did_not_sign_in_may_ask_nothing_else(method: str, path: str) -> None:
    front = Front(_tunnel())
    assert await front.ask(path, _cookie("driver"), method) == 401
    assert front.woken == []


async def test_an_invitation_that_nobody_wrote_wakes_nothing() -> None:
    for registry in (Registry(), _tunnel(), _tunnel(share_invite_hash=hash_token("welcome"))):
        front = Front(registry)
        assert await front.ask("/s/s1?invite=made-up", {}) == 404
        assert front.woken == []


@pytest.mark.parametrize("field", ["share_invite_hash", "control_invite_hash"])
async def test_an_invitation_is_for_the_object_to_redeem(field: str) -> None:
    front = Front(_tunnel(**{field: hash_token("welcome")}))
    await front.ask("/s/s1?invite=welcome", {})
    assert front.woken == ["s1"]


async def test_an_entry_that_is_no_entry_lets_nobody_in() -> None:
    registry = Registry()
    registry.data["session:s1"] = '["no entry"]'
    front = Front(registry)
    assert await front.ask("/ws/browser/s1/term", {**UPGRADE, **_cookie("guest")}) == 401
    assert await front.ask("/tunnel/s1", {**UPGRADE, **bearer("agent")}) == 403
    assert await front.ask("/s/s1?invite=welcome", {}) == 404
    assert front.woken == []


async def test_an_object_writes_nothing_down_of_whom_it_turns_away() -> None:
    edge = Edge(registry=Registry({"s1": {"visibility": "private", "owner": "alice"}}))
    refused = [
        ("/ws/worker/s1/term", {**UPGRADE, **bearer("made-up")}),
        ("/ws/browser/s1/term", UPGRADE),
        ("/ws/browser/s1/term", {**UPGRADE, **signed_in("viewer", "mallory")}),
        ("/ws/browser/s1/term", {**UPGRADE, **signed_in("admin"), "Sec-Fetch-Site": "cross-site"}),
        ("/api/sessions/s1", {}),
        ("/api/sessions/s1", signed_in("viewer", "mallory")),
    ]
    for path, headers in refused:
        assert (await edge.ask(path, headers=headers))[0] in {401, 403}
    assert edge.rows() == {}

    assert (await edge.ask("/api/sessions/s1", headers=signed_in("viewer", "alice")))[0] == 200
    assert edge.rows() == {"session_meta": 1, "runtime_activations": 1}


async def test_a_runtime_that_a_socket_wakes_is_counted_too() -> None:
    edge = Edge(registry=for_everybody())
    browser = await edge.browser("viewer")
    assert edge.runtime._runtime_activation_seq == 1
    edge.wake()
    await edge.runtime.webSocketMessage(browser, "")
    assert edge.runtime._runtime_activation_seq == 2
