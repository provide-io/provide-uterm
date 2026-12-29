#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A link to a session is for its terminal, and never for the session itself.

A share link shows the terminal and a control link drives it. Managing the
session, which includes sending its output elsewhere, is for its owner and the
admins of the deployment, whatever link they hold besides. Signing in as
somebody else adds nothing to a link.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, Registry, request, signed_in

from provide.uterm.tunnel.token_hash import hash_token

LINKS = {name: {"cookie": f"uterm_tunnel_s1={name}"} for name in ("share", "control")}
NOBODY = {
    "without a sign-in": {},
    "as a viewer": signed_in("viewer", "bob"),
    "as an operator": signed_in("operator", "bob"),
}
# What the hosted server asks for besides owning it: a viewer has none of the capabilities to control a session.
WATCHES_THEIR_OWN = {"as its owner, who is a viewer now": signed_in("viewer", "alice")}
MANAGERS = {"the owner": signed_in("operator", "alice"), "an admin": signed_in("admin", "carol")}
HOOK = {"url": "https://hooks.example.test/"}
MANAGES: list[tuple[str, str, dict[str, Any]]] = [
    ("PATCH", "", {"visibility": "public"}),
    ("DELETE", "", {}),
    ("POST", "/connect", {}),
    ("POST", "/disconnect", {}),
    ("POST", "/restart", {}),
    ("POST", "/clear", {}),
    ("POST", "/annotate", {"label": "x"}),
    ("POST", "/analyze", {}),
    ("POST", "/webhooks", HOOK),
    ("GET", "/webhooks", {}),
    ("DELETE", "/webhooks/w1", {}),
    ("POST", "/worker/s1/disconnect_worker", {}),
]


@pytest.fixture(autouse=True)
def _no_wait_for_the_worker(monkeypatch: pytest.MonkeyPatch) -> None:
    async def analysis(*_args: object, **_kwargs: object) -> None:
        return None

    monkeypatch.setattr("provide.uterm.cloudflare.api.http_routes._session._wait_for_analysis", analysis)


async def _tunnel() -> Edge:
    entry = {f"{name}_token_hash": hash_token(name) for name in LINKS}
    edge = Edge(registry=Registry({"s1": {"visibility": "private", "owner": "alice", **entry}}))
    await edge.worker()
    edge.runtime.store.save_webhook("w1", "s1", "https://hooks.example.test/")
    return edge


async def _ask(edge: Edge, route: tuple[str, str, dict[str, Any]], who: dict[str, str]) -> int:
    method, path, body = route
    path = path if path.startswith("/worker/") else f"/api/sessions/s1{path}"
    return (await edge.ask(path, method=method, body=body, headers=who))[0]


@pytest.mark.parametrize("who", (NOBODY | WATCHES_THEIR_OWN).values(), ids=[*NOBODY, *WATCHES_THEIR_OWN])
@pytest.mark.parametrize("link", LINKS.values(), ids=LINKS)
@pytest.mark.parametrize("route", MANAGES, ids=lambda route: f"{route[0]} {route[1]}")
async def test_a_link_manages_nothing(
    route: tuple[str, str, dict[str, Any]], link: dict[str, str], who: dict[str, str]
) -> None:
    edge = await _tunnel()
    assert await _ask(edge, route, {**link, **who}) == 403


@pytest.mark.parametrize("who", MANAGERS.values(), ids=MANAGERS)
@pytest.mark.parametrize("link", [{}, *LINKS.values()], ids=["none", *LINKS])
@pytest.mark.parametrize("route", MANAGES, ids=lambda route: f"{route[0]} {route[1]}")
async def test_a_link_takes_nothing_from_who_manages_the_session(
    route: tuple[str, str, dict[str, Any]], link: dict[str, str], who: dict[str, str]
) -> None:
    edge = await _tunnel()
    assert await _ask(edge, route, {**link, **who}) == 200


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
async def test_a_control_link_drives_the_terminal(who: dict[str, str]) -> None:
    edge = await _tunnel()
    guest = {**LINKS["control"], **who}
    for mode in ("open", "hijack"):
        assert await _ask(edge, ("POST", "/mode", {"input_mode": mode}), guest) == 200
    status, lease = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=guest)
    assert status == 200
    for what, body in (("send", {"keys": "ls\r"}), ("step", {}), ("heartbeat", {}), ("release", {})):
        path = f"/worker/s1/hijack/{lease['hijack_id']}/{what}"
        assert (await edge.ask(path, method="POST", body=body, headers=guest))[0] == 200


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
async def test_a_share_link_does_not(who: dict[str, str]) -> None:
    edge = await _tunnel()
    guest = {**LINKS["share"], **who}
    assert await _ask(edge, ("POST", "/mode", {"input_mode": "open"}), guest) == 403
    assert (await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=guest))[0] == 403


@pytest.mark.parametrize(
    ("who", "role"),
    [
        ({}, "viewer"),
        (signed_in("viewer", "bob"), "viewer"),
        (signed_in("operator", "bob"), "viewer"),
        (signed_in("viewer", "alice"), "operator"),
        (signed_in("admin", "carol"), "admin"),
        ({"authorization": "Bearer not.a.token"}, "viewer"),
    ],
    ids=["nobody", "a viewer", "an operator", "the owner", "an admin", "no token of ours"],
)
async def test_a_share_link_takes_nothing_from_who_signed_in(who: dict[str, str], role: str) -> None:
    # At the terminal the higher of the two roles counts. An operator has none of
    # their own in a session that is private.
    edge = await _tunnel()
    guest = {**LINKS["share"], **who}
    browser = await edge.join("/ws/browser/s1/term", guest)
    assert next(frame for frame in browser.take() if frame["type"] == "hello")["role"] == role
    status, _ = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=guest)
    assert status == (200 if role == "admin" else 403)


async def test_a_link_is_good_while_no_sign_in_can_be_verified(monkeypatch: pytest.MonkeyPatch) -> None:
    async def out_of_reach(*_args: object) -> None:
        raise ConnectionError("the JWKS endpoint answered 503")

    edge = await _tunnel()
    monkeypatch.setattr("provide.uterm.cloudflare.do.session_runtime.auth.decode_jwt", out_of_reach)
    browser = await edge.join("/ws/browser/s1/term", {**LINKS["share"], **signed_in("admin", "carol")})
    assert next(frame for frame in browser.take() if frame["type"] == "hello")["role"] == "viewer"
    # Without a link nobody is taken for somebody who did not sign in.
    asked: Any = request("/ws/browser/s1/term", headers=signed_in("admin", "carol"))
    with pytest.raises(ConnectionError):
        await edge.runtime.browser_role_for_request(asked)


async def _release(who: dict[str, str]) -> tuple[Edge, int]:
    """Have somebody end the hijack of an admin."""
    edge = await _tunnel()
    admin = signed_in("admin", "dave")
    _, lease = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=admin)
    path = f"/worker/s1/hijack/{lease['hijack_id']}/release"
    return edge, (await edge.ask(path, method="POST", body={}, headers={**LINKS["control"], **who}))[0]


@pytest.mark.parametrize("who", NOBODY.values(), ids=NOBODY)
async def test_a_control_link_does_not_end_the_hijack_of_an_admin(who: dict[str, str]) -> None:
    edge, status = await _release(who)
    assert status == 403
    assert edge.runtime.hijack.session is not None


@pytest.mark.parametrize("who", MANAGERS.values(), ids=MANAGERS)
async def test_who_manages_the_session_ends_it_with_a_control_link_too(who: dict[str, str]) -> None:
    edge, status = await _release(who)
    assert status == 200
    assert edge.runtime.hijack.session is None


async def test_what_somebody_acquires_by_a_link_is_theirs_if_they_signed_in() -> None:
    edge = await _tunnel()
    bob, stranger = {**LINKS["control"], **NOBODY["as a viewer"]}, LINKS["control"]
    _, lease = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=bob)
    path = f"/worker/s1/hijack/{lease['hijack_id']}/release"
    assert (await edge.ask(path, method="POST", body={}, headers=stranger))[0] == 403
    assert (await edge.ask(path, method="POST", body={}, headers=bob))[0] == 200
