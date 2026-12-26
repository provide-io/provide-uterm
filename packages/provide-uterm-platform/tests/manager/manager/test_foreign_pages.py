#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A page of another site does nothing with a manager, whoever opens it.

A browser sends its requests to this machine for any page there is, and a page
needs no answer to do harm with one.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

import pytest

if TYPE_CHECKING:
    from collections.abc import Callable

TOKEN_VAR = "UTERM_MANAGER_API_TOKEN"
OPT_OUT_VAR = "UTERM_MANAGER_ALLOW_UNAUTHENTICATED"
TOKEN = "t" * 32
LISTED = "https://pages.example"
ORIGIN_REFUSED = (403, {"error": "origin not allowed"})
HOST_REFUSED = (403, {"error": "host not allowed"})


@pytest.fixture(autouse=True)
def _no_settings_of_the_session(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in (TOKEN_VAR, OPT_OUT_VAR, "UTERM_CORS_ORIGINS"):
        monkeypatch.delenv(name, raising=False)


@pytest.fixture
def fleet(fleet_of: Callable[..., Any]) -> Any:
    return fleet_of(cors_origins=[LISTED])


async def _said(fleet: Any, **headers: str) -> tuple[int, Any]:
    answer = await fleet.ask("POST", "/swarm/kill-all", headers=headers)
    return answer.status_code, answer.json()


async def _knock(fleet: Any, path: str = "/ws/swarm", **headers: str) -> list[str]:
    """What a socket is sent, its peer being gone at once."""
    sent: list[str] = []
    received = iter([{"type": "websocket.connect"}, {"type": "websocket.disconnect", "code": 1000}])

    async def receive() -> Any:
        return next(received)

    async def send(message: Any) -> None:
        sent.append(message["type"])

    scope = {
        "type": "websocket",
        "path": path,
        "raw_path": path.encode(),
        "query_string": b"",
        "scheme": "ws",
        "headers": [(name.encode(), value.encode()) for name, value in {"host": "localhost:1", **headers}.items()],
        "subprotocols": [],
    }
    await fleet.app(scope, receive, send)
    return sent


@pytest.mark.parametrize("origin", ["https://evil.example", "null", "", "http://localhost:1", "https://localhost"])
async def test_another_site_is_refused(fleet: Any, origin: str) -> None:
    await fleet.manager.spawn_agent(fleet.config(), "mine")
    assert await _said(fleet, origin=origin) == ORIGIN_REFUSED
    assert fleet.states() == {"mine": "running"}


@pytest.mark.parametrize("origin", [LISTED, LISTED.upper(), "http://localhost"])
async def test_a_listed_site_and_the_manager_itself_are_not(fleet: Any, origin: str) -> None:
    assert (await _said(fleet, origin=origin))[0] == 200


async def test_an_origin_that_is_sent_twice_is_refused_if_either_is_foreign(fleet: Any) -> None:
    for pair in ([LISTED, "https://evil.example"], ["https://evil.example", LISTED]):
        answer = await fleet.ask("POST", "/swarm/kill-all", headers=[("origin", one) for one in pair])
        assert (answer.status_code, answer.json()) == ORIGIN_REFUSED


@pytest.mark.parametrize("path", ["/ws/swarm", "/ws/mcp-client"])
async def test_a_socket_of_another_site_is_not_opened(fleet: Any, path: str) -> None:
    assert await _knock(fleet, path, origin="https://evil.example") == ["websocket.close"]
    assert await _knock(fleet, path, host="evil.example") == ["websocket.close"]
    assert await _knock(fleet, path, origin="http://localhost:1") == ["websocket.accept"]
    assert await _knock(fleet, path) == ["websocket.accept"]


async def test_a_page_with_the_token_is_still_of_another_site(
    fleet_of: Callable[..., Any], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(TOKEN_VAR, TOKEN)
    fleet = fleet_of(cors_origins=[LISTED])
    known = {"authorization": f"Bearer {TOKEN}"}
    assert await _said(fleet, origin="https://evil.example", **known) == ORIGIN_REFUSED
    assert (await _said(fleet, origin=LISTED, **known))[0] == 200


@pytest.mark.parametrize(
    "host", ["evil.example", "evil.example:2272", "localhost.evil.example", "0.0.0.0", "[::2]:1", ""]
)
async def test_a_name_pointed_at_this_machine_is_refused(fleet: Any, host: str) -> None:
    """Its pages are then of the same site as the manager."""
    await fleet.manager.spawn_agent(fleet.config(), "mine")
    assert await _said(fleet, host=host) == HOST_REFUSED
    assert fleet.states() == {"mine": "running"}


@pytest.mark.parametrize("host", ["localhost", "LocalHost:2272", "127.0.0.1:1", "[::1]", "[::1]:9"])
async def test_the_names_of_this_machine_are_served(fleet: Any, host: str) -> None:
    assert (await _said(fleet, host=host))[0] == 200


@pytest.mark.parametrize("variable", [{TOKEN_VAR: TOKEN}, {OPT_OUT_VAR: "yes"}])
async def test_a_manager_that_is_not_for_this_machine_alone_has_any_name(
    fleet_of: Callable[..., Any], monkeypatch: pytest.MonkeyPatch, variable: dict[str, str]
) -> None:
    for name, value in variable.items():
        monkeypatch.setenv(name, value)
    answer = await _said(fleet_of(), host="manager.example", authorization=f"Bearer {TOKEN}")
    assert answer[0] == 200


async def test_a_refusal_comes_before_the_body_is_read(fleet: Any) -> None:
    answer = await fleet.ask("POST", "/swarm/desired", content="[" * 5000, headers={"origin": "https://evil.example"})
    assert (answer.status_code, answer.json()) == ORIGIN_REFUSED


async def test_what_else_is_no_request_goes_on(fleet: Any) -> None:
    received = iter([{"type": "lifespan.startup"}, {"type": "lifespan.shutdown"}])
    sent: list[str] = []

    async def receive() -> Any:
        return next(received)

    async def send(message: Any) -> None:
        sent.append(message["type"])

    await fleet.app({"type": "lifespan"}, receive, send)
    assert sent == ["lifespan.startup.complete", "lifespan.shutdown.complete"]
