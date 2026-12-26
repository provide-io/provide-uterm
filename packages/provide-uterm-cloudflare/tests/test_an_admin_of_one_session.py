#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An issuer can confine the admin role to one session, and is taken at its word."""

from __future__ import annotations

import json
from typing import Any

import pytest
from cf_session_doubles import Edge, Fleet, Registry, bearer, signed_in
from cf_tokens import signed

OF_S1 = {"sub": "eve", "roles": ["admin"], "exp": 4_102_444_800, "admin_session_scope": "s1"}
CONFINED = bearer(signed(OF_S1))
ENTRY = {"visibility": "private", "owner": "alice"}


async def _role(session_id: str, who: dict[str, str]) -> str:
    edge = Edge(session_id, Registry({session_id: {"visibility": "public", "owner": "alice"}}))
    browser = await edge.join(f"/ws/browser/{session_id}/term", who)
    return str(next(frame for frame in browser.take() if frame["type"] == "hello")["role"])


async def test_is_one_there() -> None:
    edge = Edge("s1", Registry({"s1": ENTRY}))
    await edge.worker()
    assert await _role("s1", CONFINED) == "admin"
    assert (await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=CONFINED))[0] == 200
    assert (await edge.ask("/api/sessions/s1", method="PATCH", body={"tags": ["x"]}, headers=CONFINED))[0] == 200


async def test_is_none_anywhere_else() -> None:
    edge = Edge("s2", Registry({"s2": ENTRY}))
    await edge.worker()
    assert await _role("s2", CONFINED) == "viewer"
    assert (await edge.ask("/api/sessions/s2", headers=CONFINED))[0] == 403
    assert (await edge.ask("/worker/s2/hijack/acquire", method="POST", body={}, headers=CONFINED))[0] == 403
    assert (await edge.ask("/api/sessions/s2", method="DELETE", headers=CONFINED))[0] == 403


async def test_keeps_the_other_roles() -> None:
    both = bearer(signed({**OF_S1, "roles": ["operator", "admin"]}))
    assert await _role("s2", both) == "operator"


async def test_deletes_no_other_sessions_and_finds_none() -> None:
    fleet = Fleet()
    for name in ("s1", "s2"):
        fleet.registry.say(name, session_id=name, **ENTRY)
    listed = json.loads((await fleet.ask("/api/sessions", CONFINED)).body)
    assert [session["session_id"] for session in listed] == ["s1"]
    everything: Any = {"filter": {"all": True}}
    assert (await fleet.ask("/api/sessions", CONFINED, "DELETE", everything)).status == 403
    assert len(fleet.registry.data) == 2


@pytest.mark.parametrize(("tunnel", "status"), [("s1", 200), ("s2", 403)])
async def test_ends_the_links_of_that_tunnel_only(tunnel: str, status: int, monkeypatch: pytest.MonkeyPatch) -> None:
    async def told(*_args: object) -> None:
        raise ConnectionError

    monkeypatch.setattr("provide.uterm.cloudflare.api._tunnel_api.ask_the_session", told)
    fleet = Fleet()
    fleet.registry.say(tunnel, session_id=tunnel, **ENTRY)
    assert (await fleet.ask(f"/api/tunnels/{tunnel}/tokens", CONFINED, "DELETE")).status == status


async def test_has_nothing_of_a_shell_even_if_it_is_that_session() -> None:
    of_a_shell = bearer(signed({**OF_S1, "admin_session_scope": "ushell-1"}))
    edge = Edge("ushell-1")
    assert (await edge.knock("/ws/browser/ushell-1/term", of_a_shell))[0] == 403
    assert (await edge.ask("/api/sessions/ushell-1", headers=of_a_shell))[0] == 403
    fleet = Fleet()
    fleet.registry.say("ushell-1", session_id="ushell-1", **ENTRY)
    assert json.loads((await fleet.ask("/api/sessions", of_a_shell)).body) == []
    assert (await fleet.ask("/api/connect", of_a_shell, "POST", {"connector_type": "ushell"})).status == 403


@pytest.mark.parametrize("scope", ["", " ", None, 1, ["s1"], "a b", "a/b", "a" * 129, "s1\n/"])
async def test_a_confinement_that_cannot_be_read_lets_nobody_in(scope: object) -> None:
    token = bearer(signed({**OF_S1, "admin_session_scope": scope}))
    assert (await Edge("s1", Registry({"s1": ENTRY})).ask("/api/sessions/s1", headers=token))[0] == 401
    assert (await Fleet().ask("/api/sessions", token)).status == 401


async def test_one_with_space_around_it_is_read() -> None:
    token = bearer(signed({**OF_S1, "admin_session_scope": " s1 "}))
    assert await _role("s1", token) == "admin"


async def test_it_makes_nobody_an_admin() -> None:
    assert await _role("s1", bearer(signed({**OF_S1, "roles": ["viewer"]}))) == "viewer"
    assert await _role("s1", signed_in("viewer")) == "viewer"
