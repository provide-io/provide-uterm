#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The end of a sign-in ends a terminal and a lease, and an agent ends with its token.

Replays ``sign_ins``, ``newer_sign_ins``, ``leases`` and ``agents`` of the corpus ``withdrawn``.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, Socket, bearer, request
from cf_withdrawal import (
    CORPUS,
    SIGNED_IN_S,
    TOKENS,
    Clock,
    change_links,
    come,
    ending,
    fates,
    is_held,
    ring_in_time,
    session,
    shown,
    sign_in,
)
from provide.uterm.cloudflare.auth import jwt as worker_jwt
from provide.uterm.cloudflare.auth.visitor import Visitor
from provide.uterm.cloudflare.config import JwtConfig
from provide.uterm.cloudflare.state.registry import KV_REFRESH_S

from provide.uterm.server.bridge.identity import Principal
from provide.uterm.tunnel.token_hash import hash_token

SIGNED_OUT, TUNNEL_ENDED = ending("signed out"), ending("tunnel")


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> Clock:
    return Clock(monkeypatch)


# -- a sign-in -----------------------------------------------------------------


@pytest.mark.parametrize("row", CORPUS["sign_ins"])
def test_how_long_a_sign_in_is_good(row: dict[str, Any], clock: Clock) -> None:
    config = JwtConfig(mode="jwt", clock_skew_seconds=row["clock_skew_seconds"])
    claims, until = {"sub": "ann", "exp": row["exp"]}, row["good_until"]
    clock.now = 1_700_000_000.0
    assert worker_jwt._principal_from_claims(claims, config).signed_in_until == until
    if until is None:
        return
    clock.now = until - 0.001
    worker_jwt._validate_claims(claims, config)
    clock.now = until + 1
    with pytest.raises(worker_jwt.JwtValidationError, match="token has expired"):
        worker_jwt._validate_claims(claims, config)


def test_claims_that_say_no_end_have_none() -> None:
    """The token itself is refused for that. What else is derived from its claims does not hang on it."""
    config = JwtConfig(mode="jwt")
    assert worker_jwt._principal_from_claims({"sub": "ann"}, config).signed_in_until is None
    with pytest.raises(worker_jwt.JwtValidationError, match="missing exp claim"):
        worker_jwt._validate_claims({"sub": "ann"}, config)


async def test_a_sign_in_opens_nothing_from_its_end_on(clock: Clock) -> None:
    edge = session(clock)
    headers = sign_in(clock, "boss", "admin", "acme", 100)
    clock.wait(99.9)
    assert (await edge.knock("/ws/browser/s1/term", headers))[0] == 101
    clock.wait(0.1)
    assert (await edge.knock("/ws/browser/s1/term", headers))[0] == 401
    path = "/worker/s1/hijack/acquire"
    assert (await edge.ask(path, method="POST", body={}, headers=headers))[0] == 401


@pytest.mark.parametrize("exp", ["4102444800", True, float("nan"), float("inf"), [1]])
def test_an_end_that_is_no_number_is_none(exp: Any) -> None:
    with pytest.raises(worker_jwt.JwtValidationError, match="invalid exp claim"):
        worker_jwt._validate_claims({"sub": "ann", "exp": exp}, JwtConfig(mode="jwt"))


@pytest.mark.parametrize("row", CORPUS["newer_sign_ins"])
def test_which_sign_in_is_a_newer_one_of_the_same_person(row: dict[str, Any], clock: Clock) -> None:
    def person(of: dict[str, Any]) -> Principal:
        principal = Principal(
            of["subject"],
            tenant_id=of["tenant"],
            roles=frozenset({"admin"}),
            claims={} if of["issuer"] is None else {"iss": of["issuer"]},
            signed_in_until=of["good_until"],
        )
        # As it is written down and read again.
        read = Visitor.read(Visitor(principal).written()).principal
        assert read == principal
        return read

    assert person(row["newer"]).outlasts(person(row["before"])) is row["carries"]


async def test_a_sign_in_that_lasts_longer_than_an_alarm_can_be_set(clock: Clock) -> None:
    edge = session(clock, expires_at=None)
    await edge.join("/ws/browser/s1/term", sign_in(clock, "boss", "admin", "acme", 2**52))
    assert edge.alarm == 7_258_118_400_000


# -- a terminal ------------------------------------------------------------------


@pytest.mark.parametrize("sleeps", [False, True])
async def test_a_terminal_ends_with_the_sign_in_also_with_a_good_link(sleeps: bool, clock: Clock) -> None:
    edge = session(clock, expires_at=None)
    sockets = {
        "alice": await come(edge, clock, "alice"),
        "bob, with a link": await come(edge, clock, "bob", "drive"),
        "a guest": await come(edge, clock, "nobody", "drive"),
    }
    if sleeps:
        edge.wake()
    clock.wait(SIGNED_IN_S - 1)
    edge.alarm = None
    await edge.runtime.alarm()
    assert set(fates(sockets).values()) == {"stays"}
    assert edge.alarm == (clock.now + 1) * 1000
    await ring_in_time(edge, clock)
    assert fates(sockets) == {"alice": SIGNED_OUT, "bob, with a link": SIGNED_OUT, "a guest": "stays"}


async def test_a_sign_in_that_ended_opens_nothing_and_leaves_its_hijack_to_a_new_one(clock: Clock) -> None:
    edge = session(clock)
    worker = await edge.worker()
    first = sign_in(clock, "boss", "admin", "acme", 100)
    socket = await edge.join("/ws/browser/s1/term", first)
    token = socket.take()[0]["resume_token"]
    clock.wait(90)
    await edge.say(socket, {"type": "hijack_request"})
    worker.take()
    clock.wait(10)
    await edge.runtime.alarm()
    assert socket.closed == SIGNED_OUT
    assert [frame.get("action") for frame in worker.take()] == ["resume"]
    assert (await edge.knock("/ws/browser/s1/term", first))[0] == 401
    again = await come(edge, clock, "an admin of the tenant")
    again.take()
    worker.take()
    await edge.say(again, {"type": "resume", "token": token})
    assert [frame["resumed"] for frame in again.take() if frame["type"] == "hello"] == [True]
    assert [frame.get("action") for frame in worker.take()] == ["pause"]


# -- a lease -----------------------------------------------------------------------

# The Worker has no console, and reads a lease without waiting for a screen.
_AT_THE_EDGE = ("acquire", "heartbeat", "send", "step", "events", "the links are revoked")
LEASES = [
    (row["name"], steps)
    for row in CORPUS["leases"]
    if len(steps := [step for step in row["steps"] if step["how"] in _AT_THE_EDGE]) > 1
]


def _status_here(scenario: str, how: str, status: int) -> int:
    """Here only whoever took a lease renews it, also with a link."""
    others = ("another person", "somebody of the same name in another tenant")
    return 409 if how == "heartbeat" and scenario in others and status == 200 else status


@pytest.mark.parametrize(("name", "steps"), LEASES)
async def test_a_lease_lasts_as_long_as_the_newest_sign_in(
    name: str, steps: list[dict[str, Any]], clock: Clock
) -> None:
    edge = session(clock, expires_at=None)
    await edge.worker()
    lease, lasts = "", None
    for step in steps:
        how, by, lasts = step["how"], step["by"], step["lasts_s"]
        if by is None:
            await change_links(edge, clock)
        else:
            path = f"/worker/s1/hijack/{how if how == 'acquire' else f'{lease}/{how}'}"
            link = {} if by["link"] is None else {"cookie": f"uterm_tunnel_s1={TOKENS[by['link']]}"}
            status, answer = await edge.ask(
                path,
                method="GET" if how == "events" else "POST",
                body=None if how == "events" else {"keys": "x"} if how == "send" else {"lease_s": 3600},
                headers=link | sign_in(clock, by["subject"], by["role"], by["tenant"], by["ends_in_s"]),
            )
            assert (how, status) == (how, _status_here(name, how, step["status"]))
            lease = lease or answer["hijack_id"]
        assert await is_held(edge, clock) is (lasts is not None)
    if lasts is None:
        return
    edge.wake()
    clock.wait(lasts - 1)
    await edge.runtime.alarm()
    assert await is_held(edge, clock)
    clock.wait(1)
    await edge.runtime.alarm()
    assert not await is_held(edge, clock)


async def _boss_takes_it(edge: Edge, clock: Clock, who: str = "boss") -> str:
    status, answer = await edge.ask(
        "/worker/s1/hijack/acquire",
        method="POST",
        body={"lease_s": 3600},
        headers=sign_in(clock, who, "admin", "acme", 100),
    )
    assert status == 200
    return str(answer["hijack_id"])


async def test_a_use_that_is_refused_carries_nothing_over(clock: Clock) -> None:
    edge = session(clock)
    worker = await edge.worker()
    lease = await _boss_takes_it(edge, clock)
    newer = sign_in(clock, "boss", "admin", "acme", 200)
    waits = {"keys": "x", "expect_prompt_id": "none", "timeout_ms": 100}
    path = f"/worker/s1/hijack/{lease}"
    # What waits for its prompt waits by the other clock, so this one is told to go on.
    edge.runtime.last_snapshot = {"screen": ""}
    wait, edge.runtime.request_snapshot = edge.runtime.request_snapshot, _going_on(clock, edge)
    assert (await edge.ask(f"{path}/send", method="POST", body=waits, headers=newer))[0] == 409
    edge.runtime.request_snapshot = wait
    worker.fails = True
    for how, body in (("send", {"keys": "x"}), ("step", {})):
        assert (await edge.ask(f"{path}/{how}", method="POST", body=body, headers=newer))[0] == 409, how
    clock.wait(100)
    await edge.runtime.alarm()
    assert not await is_held(edge, clock)


def _going_on(clock: Clock, edge: Edge) -> Any:
    async def later() -> None:
        clock.wait(0.2)
        edge.runtime.last_snapshot = {"screen": "another"}

    return later


async def test_a_lease_is_not_carried_over_to_a_sign_in_that_has_less_by_then(
    clock: Clock, monkeypatch: pytest.MonkeyPatch
) -> None:
    edge = session(clock)
    await edge.worker()
    lease = await _boss_takes_it(edge, clock, "bob")
    read = edge.runtime.request_json

    async def slow(request: Any) -> dict[str, Any]:
        payload = await read(request)
        await change_links(edge, clock)
        return payload

    monkeypatch.setattr(edge.runtime, "request_json", slow)
    newer = {"cookie": f"uterm_tunnel_s1={TOKENS['drive']}", **sign_in(clock, "bob", "operator", "acme", 200)}
    path = f"/worker/s1/hijack/{lease}/heartbeat"
    assert (await edge.ask(path, method="POST", body={"lease_s": 3600}, headers=newer))[0] == 200
    clock.wait(100)
    await edge.runtime.alarm()
    assert not await is_held(edge, clock)


# -- a worker ------------------------------------------------------------------------

HOME = "192.0.2.7"
_PATHS = ("/tunnel/s1", "/ws/worker/s1/term", "/ws/raw/s1/term")


def _tunnel(clock: Clock, tokens: dict[str, Any] | None) -> dict[str, Any]:
    entry = {**CORPUS["sessions"]["of the operators"], "credentials_at": clock.now}
    if tokens is None:
        return entry
    ends_in_s = tokens.get("expires_in_s")
    return entry | {
        "worker_token_hash": hash_token(tokens["worker"]),
        "issued_ip": tokens.get("issued_to"),
        "expires_at": None if ends_in_s is None else clock.now + ends_in_s,
    }


@pytest.mark.parametrize("row", CORPUS["agents"], ids=lambda row: f"{row['came_with']}, {row['change']}")
@pytest.mark.parametrize("told", [False, True])
@pytest.mark.parametrize("path", _PATHS)
async def test_a_worker_ends_with_the_token_that_it_came_with(
    path: str, told: bool, row: dict[str, Any], clock: Clock
) -> None:
    edge = session(clock)
    edge.settings["TUNNEL_IP_BINDING"] = "true"
    edge.registry.say("s1", **_tunnel(clock, {"worker": "run"}))
    edge.wake()
    came_with = "run" if row["came_with"] == "tunnel" else WORKER_BEARER
    asked = {**bearer(came_with), "CF-Connecting-IP": HOME}
    agent, watcher = await edge.join(path, asked), await come(edge, clock, "alice")
    watcher.take()
    clock.wait(KV_REFRESH_S)
    if told and row["as"] is not None:
        await change_links(edge, clock)
    else:
        edge.wake()
    edge.registry.say("s1", **_tunnel(clock, row["tokens"]))
    # A token is good up to the moment that it ends, and that one too.
    clock.wait(0.001)
    await edge.runtime.alarm()
    assert (agent.closed or "stays") == ("stays" if row["as"] is None else ending(row["as"]))
    if agent.closed is not None and path != "/ws/raw/s1/term":
        assert "worker_disconnected" in [frame["type"] for frame in watcher.take()]
    assert (await edge.knock(path, asked))[0] == (101 if row["let_in"] else 403)


async def _agent(edge: Edge, clock: Clock) -> Socket:
    edge.registry.say("s1", **_tunnel(clock, {"worker": "run"}))
    return await edge.join("/tunnel/s1", bearer("run"))


async def test_an_agent_stays_while_the_registry_does_not_answer(clock: Clock) -> None:
    edge = session(clock)
    agent = await _agent(edge, clock)
    edge.wake()
    edge.registry.fails = True
    await ring_in_time(edge, clock)
    assert agent.closed is None
    edge.registry.fails = False
    edge.registry.say("s1", **_tunnel(clock, {"worker": "another"}))
    await ring_in_time(edge, clock)
    assert agent.closed == TUNNEL_ENDED


async def test_a_worker_of_whom_it_is_not_known_what_it_came_with_stays(clock: Clock) -> None:
    edge = session(clock)
    worker = await edge.worker()
    worker.attachment = worker.attachment.replace('"visitor"', '"other"')
    edge.wake()
    await change_links(edge, clock)
    assert worker.closed is None


async def test_who_opened_a_socket_is_known_also_where_that_could_not_be_written_down(clock: Clock) -> None:
    edge = session(clock)

    class Bare(Socket):
        def serializeAttachment(self, value: Any) -> None:  # noqa: N802
            raise RuntimeError("the attachment is too long")

    socket = Bare()
    await edge.runtime._ensure_entry()
    visitor = await edge.runtime.visitor_of(request("/", headers=shown(clock, "bob")))
    edge.sockets.append(socket)
    await edge.runtime.join(socket, "browser", "operator", visitor)
    await change_links(edge, clock)
    assert socket.closed is None
