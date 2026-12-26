#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A link to a tunnel lets one person in, once, and the registry does not say how."""

from __future__ import annotations

import json
import time
from http.cookies import SimpleCookie
from typing import Any

import pytest
from cf_session_doubles import ORIGIN, Fleet, signed_in

LINKS = [("share_url", "session"), ("control_url", "operator")]


async def _tunnel(fleet: Fleet) -> dict[str, Any]:
    response = await fleet.ask("/api/tunnels", signed_in("operator"), "POST", {})
    assert response.status == 200
    return json.loads(response.body)


def _token(response: Any) -> str:
    (cookie,) = SimpleCookie(response.headers["Set-Cookie"]).values()
    return cookie.value


@pytest.mark.parametrize("rotated", [False, True])
@pytest.mark.parametrize(("link", "page"), LINKS)
async def test_whoever_follows_it_is_let_in_once(link: str, page: str, rotated: bool) -> None:
    fleet = Fleet()
    tunnel = await _tunnel(fleet)
    if rotated:
        path = f"/api/tunnels/{tunnel['tunnel_id']}/tokens/rotate"
        tunnel = json.loads((await fleet.ask(path, signed_in("operator"), "POST")).body)
    path = tunnel[link].removeprefix(ORIGIN)
    first = await fleet.ask(path, {})
    assert (first.status, first.headers["location"]) == (302, f"/app/{page}/{tunnel['tunnel_id']}")
    cookie = {"cookie": first.headers["Set-Cookie"].partition(";")[0]}
    assert (await fleet.ask(f"/app/{page}/{tunnel['tunnel_id']}", cookie)).status == 200
    assert (await fleet.ask(path, {})).status == 404


async def test_the_registry_does_not_have_what_it_lets_in_with() -> None:
    """Neither before a link is followed, nor afterwards, nor when nobody follows it."""
    fleet = Fleet()
    tunnel = await _tunnel(fleet)
    before = json.dumps(fleet.registry.data)
    for link, _page in LINKS:
        token = _token(await fleet.ask(tunnel[link].removeprefix(ORIGIN), {}))
        for stored in (before, json.dumps(fleet.registry.data)):
            assert token not in stored
            assert tunnel[link].partition("invite=")[2] not in stored


@pytest.mark.parametrize("method", ["HEAD", "POST"])
@pytest.mark.parametrize(("link", "page"), LINKS)
async def test_who_only_looks_whether_it_is_there_does_not_use_it_up(link: str, page: str, method: str) -> None:
    fleet = Fleet()
    path = (await _tunnel(fleet))[link].removeprefix(ORIGIN)
    assert (await fleet.ask(path, {}, method)).status == 404
    assert (await fleet.ask(path, {})).status == 302


@pytest.mark.parametrize(
    ("settings", "asked", "lasts"),
    [
        ({}, {}, 3600),
        ({"TUNNEL_TOKEN_TTL_S": "600"}, {}, 600),
        ({"TUNNEL_TOKEN_TTL_S": "600"}, {"ttl_s": 700}, 700),
        ({"TUNNEL_TOKEN_TTL_S": "600"}, {"ttl_s": 1}, 60),
        ({"TUNNEL_TOKEN_TTL_S": "600"}, {"ttl_s": 86400}, 14400),
        ({"TUNNEL_TOKEN_TTL_S": "172800"}, {}, 172800),
    ],
)
async def test_a_tunnel_lasts_as_long_as_the_deployment_says(
    settings: dict[str, str], asked: dict[str, int], lasts: int
) -> None:
    """Whoever makes it may ask for another time, of a minute at least and 24 times the usual one at most."""
    fleet = Fleet(**settings)
    before = time.time()
    tunnel = json.loads((await fleet.ask("/api/tunnels", signed_in("operator"), "POST", asked)).body)
    assert before + lasts <= tunnel["expires_at"] <= time.time() + lasts
    entry = fleet.registry.entry(tunnel["tunnel_id"])
    assert entry is not None
    assert entry["expires_at"] == tunnel["expires_at"]


async def test_it_leads_nowhere_after_five_minutes(monkeypatch: pytest.MonkeyPatch) -> None:
    fleet = Fleet()
    path = (await _tunnel(fleet))["share_url"].removeprefix(ORIGIN)
    now = time.time()
    monkeypatch.setattr(time, "time", lambda: now + 301)
    assert (await fleet.ask(path, {})).status == 404
    monkeypatch.setattr(time, "time", lambda: now + 299)
    assert (await fleet.ask(path, {})).status == 302
