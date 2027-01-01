#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What is left to somebody of what they came with."""

from __future__ import annotations

import asyncio
import math
from types import SimpleNamespace
from typing import Any
from unittest import mock

import pytest

from provide.uterm.server.api_keys import ApiKeyStore
from provide.uterm.server.app.factory_tunnel_auth import with_link
from provide.uterm.server.authorization import AuthorizationService
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes import ws_gui_vnc
from provide.uterm.server.models import AuthConfig, SessionDefinition
from provide.uterm.server.policy import SessionPolicyResolver
from provide.uterm.server.withdrawal import (
    CHANGED,
    LINK_ENDED,
    SIGNED_OUT,
    UNANSWERED,
    End,
    NoAnswerError,
    Patience,
    Visit,
    Visits,
)
from provide.uterm.server.withdrawal_judge import AGENT, AGENT_TOKEN, CONSOLE, READER, TERMINAL, SessionJudge
from provide.uterm.tunnel.token_hash import hash_token

from .test_withdrawn_corpus import CORPUS

NOW = 1000.0
LEASE = "lease"


def person(subject: str, role: str = "operator", tenant: str | None = "acme", **more: Any) -> Principal:
    return Principal(subject, tenant_id=tenant, roles=frozenset({role}), scopes=frozenset({"*"}), **more)


ALICE, BOB, BOSS = person("alice"), person("bob"), person("boss", "admin")
STRANGER = person("alice", tenant="globex")
NOBODY = Principal("anonymous", roles=frozenset({"viewer"}))
WATCHES = Principal(
    "share:s1:viewer", roles=frozenset({"viewer"}), scopes=frozenset({"session.read"}), tunnel_share=True
)
DRIVES = Principal("share:s1:operator", roles=frozenset({"admin"}), scopes=frozenset({"*"}), admin_session_scope="s1")


class World:
    """A session, its links, the API keys, and somebody who judges."""

    def __init__(self, provider: Any = None, **session: Any) -> None:
        self.session: SessionDefinition | None = SessionDefinition(
            session_id="s1", **({"owner": "alice", "tenant_id": "acme", "visibility": "operator"} | session)
        )
        self.tokens: dict[str, dict[str, Any]] = {
            "s1": {"share_token_hash": hash_token("watch"), "control_token_hash": hash_token("drive")}
        }
        self.keys = ApiKeyStore()
        self.authz = AuthorizationService(provider) if provider else AuthorizationService()
        self.auth = AuthConfig()
        self.policy = SessionPolicyResolver(self.auth, self.authz)
        self.now = NOW
        self.judge = SessionJudge(
            self.policy,
            definition=lambda session_id: self.session if session_id == "s1" else None,
            tunnel_tokens=self.tokens,
            api_keys=self.keys,
            clock=lambda: self.now,
        )

    async def visit(self, door: str, who: Principal, link: Principal | None = None) -> Visit:
        """Somebody who was let in just now."""
        principal = who if link is None else with_link(who, link)
        state: dict[str, Any] = {"uterm_principal": principal}
        if link is not None:
            state["uterm_share_token"] = "watch" if link is WATCHES else "drive"
        if door == TERMINAL:
            may = await self.policy.browser_role(principal, self.session)
            assert may is not None
            state |= {
                "uterm_admitted_role": may.role,
                "uterm_admitted_adhoc": self.session is None,
                "uterm_only_watches": may.only_watches,
            }
        elif door == READER:
            assert self.session is not None
            state["uterm_only_watches"] = not await self.authz.reaches(principal, self.session)
        visit = Visit("s1", door, state)
        assert self.judge.let_in(visit)
        assert not self.judge.lost(visit)
        assert await self.judge.judge(visit) is None
        return visit

    def key(self, role: str = "operator", *, name: str = "k") -> Principal:
        _raw, record = self.keys.create_for_tenant("acme", name, scopes=frozenset({role}))
        return person(f"apikey:{record.key_id}", role)


def refusal(end: End | None) -> tuple[int, int, str]:
    assert end is not None
    return end.code, end.status, end.detail


PRIVILEGES = "insufficient privileges"
UNKNOWN = "unknown session: s1"
SIGN_IN = "authentication required"


async def test_whoever_was_not_let_in_yet_is_nobody() -> None:
    judge = World().judge
    visit = Visit("s1", TERMINAL, {})
    assert (judge.let_in(visit), judge.lost(visit), judge.cut_off(visit)) == (False, False, False)
    assert judge.good_for_s(visit) == math.inf
    visit.state["uterm_principal"] = ALICE
    # They have a name, but nobody said yet what they may.
    assert judge.let_in(visit) is False
    visit.state["uterm_admitted_role"] = "viewer"
    assert judge.let_in(visit) is True


# --- links --------------------------------------------------------------------------


@pytest.mark.parametrize("door", [TERMINAL, READER])
@pytest.mark.parametrize("link", [WATCHES, DRIVES])
@pytest.mark.parametrize(
    ("who", "refused"),
    [(NOBODY, (4410, 401, SIGN_IN)), (STRANGER, (4410, 404, UNKNOWN))],
)
@pytest.mark.parametrize("how", ["revoked", "rotated", "expired"])
async def test_a_link_that_is_gone_ends_what_it_opened(
    door: str, link: Principal, who: Principal, refused: Any, how: str
) -> None:
    world = World()
    world.tokens["s1"]["expires_at"] = NOW + 5
    visit = await world.visit(door, who, link)
    assert world.judge.good_for_s(visit) == 5
    if how == "revoked":
        del world.tokens["s1"]
    elif how == "rotated":
        world.tokens["s1"] |= {"share_token_hash": hash_token("a"), "control_token_hash": hash_token("b")}
    else:
        world.now += 5
    assert world.judge.lost(visit)
    assert world.judge.good_for_s(visit) == math.inf
    assert refusal(await world.judge.judge(visit)) == refused


@pytest.mark.parametrize("door", [CONSOLE, LEASE])
async def test_a_control_link_that_is_gone_ends_what_was_driven_with_it(door: str) -> None:
    world = World()
    stranger, bob, boss = [await world.visit(door, who, DRIVES) for who in (STRANGER, BOB, BOSS)]
    world.tokens.clear()
    assert refusal(await world.judge.judge(stranger)) == (4410, 404, UNKNOWN)
    assert refusal(await world.judge.judge(bob)) == (4410, 403, PRIVILEGES)
    # An admin needed no link.
    assert await world.judge.judge(boss) is None


async def test_a_lease_that_nobody_signed_in_for() -> None:
    world = World()
    visit = await world.visit(LEASE, NOBODY, DRIVES)
    world.tokens.clear()
    assert refusal(await world.judge.judge(visit)) == (4410, 401, SIGN_IN)


async def test_whoever_may_as_much_without_the_link_stays() -> None:
    world = World()
    bob, more = await world.visit(TERMINAL, BOB, WATCHES), await world.visit(TERMINAL, BOB, DRIVES)
    reads = await world.visit(READER, BOB, WATCHES)
    world.tokens.clear()
    assert [await world.judge.judge(visit) for visit in (bob, reads)] == [None, None]
    # The browser comes back with the lower role, which it would not after the code of a link.
    assert await world.judge.judge(more) == CHANGED


async def test_a_link_without_an_expiry_does_not_expire() -> None:
    world = World()
    visit = await world.visit(TERMINAL, NOBODY, WATCHES)
    world.now += 1e9
    assert (world.judge.good_for_s(visit), await world.judge.judge(visit)) == (math.inf, None)


async def test_the_token_of_one_kind_is_no_link_of_the_other() -> None:
    world = World()
    visit = await world.visit(TERMINAL, NOBODY, WATCHES)
    world.tokens["s1"] = {"share_token_hash": hash_token("new"), "control_token_hash": hash_token("watch")}
    assert world.judge.lost(visit)


# --- API keys ------------------------------------------------------------------------


@pytest.mark.parametrize("how", ["revoked", "expired"])
@pytest.mark.parametrize("door", [TERMINAL, READER, CONSOLE, LEASE])
async def test_an_api_key_that_is_gone_ends_what_it_opened(door: str, how: str) -> None:
    world = World()
    who, other = world.key("admin"), world.key("admin", name="other")
    record = world.keys.find(who.subject_id.removeprefix("apikey:"))
    assert record is not None
    record.expires_at = NOW + 7
    visit, others = await world.visit(door, who), await world.visit(door, other)
    linked = await world.visit(door, who, DRIVES)
    assert (world.judge.good_for_s(visit), world.judge.good_for_s(others)) == (7, math.inf)
    if how == "revoked":
        assert world.keys.revoke(record.key_id)
    else:
        world.now += 7
    assert (world.judge.lost(visit), world.judge.lost(others)) == (True, False)
    assert refusal(await world.judge.judge(visit)) == (4403, 401, SIGN_IN)
    assert await world.judge.judge(others) is None
    # The link is still good, and gives as much, but for a console: that needs a sign-in.
    left = await world.judge.judge(linked)
    assert left is None if door != CONSOLE else refusal(left) == (4403, 403, PRIVILEGES)
    world.tokens.clear()
    assert refusal(await world.judge.judge(linked)) == (4410, 401, SIGN_IN)


async def test_a_link_without_its_key_is_that_of_somebody_who_never_signed_in() -> None:
    """What they may in general is known here then, and no engine is asked."""
    world = World(Engine())
    who = world.key()
    visit = await world.visit(CONSOLE, who, DRIVES)
    assert world.keys.revoke(who.subject_id.removeprefix("apikey:"))
    # The engine says yes to everything.
    assert await world.judge.judge(visit) == CHANGED


@pytest.mark.parametrize("link", [WATCHES, DRIVES])
async def test_a_console_is_not_opened_with_a_link_alone(link: Principal) -> None:
    world = World()
    nobody = with_link(NOBODY, link)
    door = SimpleNamespace(
        app=SimpleNamespace(
            state=SimpleNamespace(
                uterm_authz=world.authz,
                uterm_registry=SimpleNamespace(get_definition=mock.AsyncMock(return_value=world.session)),
            )
        )
    )
    assert await ws_gui_vnc._may_attach(door, nobody, "s1") is False  # type: ignore[arg-type]
    state = {"uterm_principal": nobody, "uterm_share_token": "watch" if link is WATCHES else "drive"}
    assert await world.judge.judge(Visit("s1", CONSOLE, state)) == CHANGED


async def test_a_name_that_looks_like_an_api_key_is_a_name() -> None:
    world = World(visibility="public")
    visit = await world.visit(TERMINAL, person("apikey:0123"))
    assert (world.judge.lost(visit), world.judge.good_for_s(visit)) == (False, math.inf)


async def test_the_first_to_expire_is_waited_for() -> None:
    world = World()
    who = world.key()
    record = world.keys.find(who.subject_id.removeprefix("apikey:"))
    assert record is not None
    record.expires_at, world.tokens["s1"]["expires_at"] = NOW + 9, NOW + 4
    visit = await world.visit(TERMINAL, who, WATCHES)
    assert world.judge.good_for_s(visit) == 4
    world.now += 4
    assert world.judge.good_for_s(visit) == 5


# --- the session ------------------------------------------------------------------------


@pytest.mark.parametrize("door", [TERMINAL, READER])
async def test_a_session_that_is_shown_to_fewer_people(door: str) -> None:
    world = World(visibility="public")
    assert world.session is not None
    alice, boss, bob = [await world.visit(door, who) for who in (ALICE, BOSS, BOB)]
    stranger = await world.visit(door, STRANGER)
    world.session.visibility = "operator"
    assert [await world.judge.judge(visit) for visit in (alice, boss, bob)] == [None, None, None]
    assert refusal(await world.judge.judge(stranger)) == (4403, 404, UNKNOWN)
    world.session.visibility = "private"
    assert [await world.judge.judge(visit) for visit in (alice, boss)] == [None, None]
    assert refusal(await world.judge.judge(bob)) == (4403, 403, PRIVILEGES)


async def test_whoever_gets_a_lower_role_is_ended_and_a_higher_one_waits() -> None:
    world = World(owner="carol", visibility="public")
    assert world.session is not None
    carol, bob = (
        await world.visit(TERMINAL, person("carol", "viewer")),
        await world.visit(TERMINAL, person("bob", "viewer")),
    )
    world.session.owner = "bob"
    assert await world.judge.judge(carol) == CHANGED
    assert await world.judge.judge(bob) is None


@pytest.mark.parametrize("door", [TERMINAL, READER, CONSOLE, LEASE])
async def test_a_session_of_another_tenant(door: str) -> None:
    world = World(visibility="public")
    assert world.session is not None
    boss = await world.visit(door, BOSS)
    world.session.tenant_id = "globex"
    # The role of whoever only watches is lower, or they were told of the people in it.
    assert await world.judge.judge(boss) == CHANGED


@pytest.mark.parametrize("door", [TERMINAL, READER])
async def test_whoever_is_no_longer_of_the_session_only_watches_it_from_now_on(door: str) -> None:
    world = World(visibility="public")
    assert world.session is not None
    viewer, stranger = (
        await world.visit(door, person("eve", "viewer")),
        await world.visit(door, person("eve", "viewer", "globex")),
    )
    world.session.tenant_id = "globex"
    # The same role, but not the same sight. The other one has more now.
    assert await world.judge.judge(viewer) == CHANGED
    assert await world.judge.judge(stranger) is None


async def test_a_reader_of_whom_nobody_said_whether_they_only_watch() -> None:
    world = World(visibility="public")
    visit = await world.visit(READER, BOB)
    del visit.state["uterm_only_watches"]
    assert world.session is not None
    world.session.tenant_id = "globex"
    assert await world.judge.judge(visit) is None


async def test_a_session_that_is_deleted_ends_nothing_but_what_a_link_or_key_opened() -> None:
    world = World()
    alice, linked = await world.visit(TERMINAL, ALICE), await world.visit(TERMINAL, STRANGER, WATCHES)
    world.session = None
    assert await world.judge.judge(alice) is None
    world.tokens.clear()
    assert await world.judge.judge(alice) is None
    assert await world.judge.judge(linked) == LINK_ENDED


async def test_a_worker_without_a_session() -> None:
    world = World()
    world.session = None
    world.auth.allow_adhoc_browser_observers = True
    root, bob = await world.visit(TERMINAL, person("root", "admin", None)), await world.visit(TERMINAL, BOB)
    world.auth.allow_adhoc_browser_observers = False
    assert await world.judge.judge(root) is None
    assert await world.judge.judge(bob) == CHANGED


@pytest.mark.parametrize("door", [READER, CONSOLE, LEASE])
async def test_nothing_but_a_terminal_stays_without_a_session(door: str) -> None:
    world = World()
    visit = await world.visit(door, BOSS)
    world.session = None
    assert await world.judge.judge(visit) is None
    # Nobody says that of one of these, and it would open nothing.
    visit.state["uterm_admitted_adhoc"] = True
    assert await world.judge.judge(visit) == CHANGED


async def test_a_terminal_of_which_nobody_said_that_it_had_no_session() -> None:
    world = World()
    visit = await world.visit(TERMINAL, STRANGER, WATCHES)
    del visit.state["uterm_admitted_adhoc"]
    world.session = None
    assert await world.judge.judge(visit) is None


# --- viewers whose tokens are revoked -----------------------------------------------------


async def test_a_revoked_viewer_is_cut_off() -> None:
    world = World(visibility="public")
    old, new = [Principal("share:s1:guest", roles=frozenset({"viewer"}), claims={"iat": iat}) for iat in (100, 900)]
    visits = [await world.visit(TERMINAL, who) for who in (old, new, BOB)]
    world.authz.revoke_share_viewers("s1", now=500.0)
    assert [world.judge.cut_off(visit) for visit in visits] == [True, False, False]
    # Nothing that opened it is gone: it is its age that counts.
    assert not world.judge.lost(visits[0])
    assert [await world.judge.judge(visit) for visit in visits] == [LINK_ENDED, None, None]


# --- an engine ------------------------------------------------------------------------------


class Engine(WebhookAuthorizationProvider):
    """Answers by action, and is silent about what it has no answer to."""

    def __init__(self) -> None:
        super().__init__("https://policy.invalid/")
        self.says: dict[str, Any] = {}
        self.otherwise: Any = {"allow": True, "role": "operator"}
        self.busy = self.most = 0

    async def _ask(self, payload: Any, read: Any, otherwise: Any) -> Any:
        self.busy += 1
        self.most = max(self.most, self.busy)
        await asyncio.sleep(0)
        self.busy -= 1
        answer = self.says.get(payload["action"], self.otherwise)
        if isinstance(answer, Exception):
            raise answer
        return await super()._ask(payload | {"answer": answer}, read, otherwise)

    async def _post(self, body: bytes) -> Any:
        import json

        from provide.uterm.server import _http

        answer = json.loads(body)["answer"]
        if answer is None:
            raise OSError("away")
        return _http.Answer(200, json.dumps(answer).encode())


async def test_an_explicit_no_ends_and_silence_does_not() -> None:
    engine = Engine()
    world = World(engine)
    visit = await world.visit(TERMINAL, BOB)
    engine.otherwise = None
    with pytest.raises(NoAnswerError, match=r"session\.read.*OSError|OSError"):
        await world.judge.judge(visit)
    engine.otherwise = {"allow": False}
    assert await world.judge.judge(visit) == CHANGED
    engine.otherwise, engine.says = {"allow": True}, {"resolve_role": None}
    with pytest.raises(NoAnswerError):
        await world.judge.judge(visit)
    engine.says = {"resolve_role": {"role": "viewer"}}
    assert await world.judge.judge(visit) == CHANGED
    engine.says = {"resolve_role": {"role": "admin"}}
    assert await world.judge.judge(visit) is None


async def test_a_no_stays_a_no_when_the_rest_is_silence() -> None:
    """Whether they know of the session is asked after the verdict, for the words of the refusal."""
    engine = Engine()
    world = World(engine, tenant_id=None)
    who = person("bob", tenant=None)
    visit = await world.visit(READER, who)
    asked = 0

    async def once(_principal: Any, _session: Any) -> bool:
        nonlocal asked
        asked += 1
        engine.otherwise = None
        return False

    engine.can_read_session = once  # type: ignore[method-assign]
    engine.says = {"admin": {"allow": True}}
    assert refusal(await world.judge.judge(visit)) == (4403, 403, PRIVILEGES)
    assert asked == 1


async def test_whoever_lost_something_for_certain_does_not_go_on_in_silence() -> None:
    engine = Engine()
    world = World(engine)
    linked, needs_none = await world.visit(TERMINAL, BOB, DRIVES), await world.visit(TERMINAL, BOB, WATCHES)
    key = await world.visit(TERMINAL, world.key())
    world.tokens.clear()
    engine.otherwise = None
    assert await world.judge.judge(linked) == UNANSWERED
    assert await world.judge.judge(needs_none) == UNANSWERED
    with pytest.raises(NoAnswerError):
        await world.judge.judge(key)


async def test_a_judge_that_fails_has_no_answer() -> None:
    engine = Engine()
    world = World(engine)
    visit, linked = await world.visit(TERMINAL, BOB), await world.visit(TERMINAL, BOB, DRIVES)
    engine.otherwise = RuntimeError("broken")
    with pytest.raises(RuntimeError, match="broken"):
        await world.judge.judge(visit)
    world.tokens.clear()
    assert await world.judge.judge(linked) == UNANSWERED


async def test_an_engine_is_asked_about_32_at_once() -> None:
    engine = Engine()
    world = World(engine)
    visits = [await world.visit(READER, BOB) for _ in range(100)]
    engine.most = 0
    await asyncio.gather(*(world.judge.judge(visit) for visit in visits))
    assert engine.most == 32


async def test_a_console_needs_its_own_right_besides() -> None:
    engine = Engine()
    world = World(engine)
    console, lease = await world.visit(CONSOLE, BOB), await world.visit(LEASE, BOB)
    engine.says = {"graphical.session.attach": {"allow": False}}
    assert await world.judge.judge(console) == CHANGED
    assert await world.judge.judge(lease) is None
    engine.says = {"session.control.hijack": {"allow": False}}
    assert await world.judge.judge(console) == CHANGED
    assert await world.judge.judge(lease) == CHANGED


# --- the sign-in --------------------------------------------------------------------


@pytest.mark.parametrize("door", [TERMINAL, CONSOLE, READER, LEASE])
@pytest.mark.parametrize("link", [None, WATCHES, DRIVES])
async def test_the_end_of_a_sign_in_ends_what_it_opened(door: str, link: Principal | None) -> None:
    """Also what a link would still be enough for: that is opened anew, by nobody in particular."""
    world = World()
    visit = await world.visit(door, person("boss", "admin", signed_in_until=NOW + 5), link)
    assert world.judge.good_for_s(visit) == 5
    world.now += 4.99
    assert await world.judge.judge(visit) is None
    world.now = NOW + 5
    assert world.judge.lost(visit)
    assert world.judge.good_for_s(visit) == math.inf
    assert await world.judge.judge(visit) == End(4401, "your sign-in has ended", 401, SIGN_IN)


async def test_nobody_is_asked_about_a_sign_in_that_has_ended() -> None:
    world = World()
    visit = await world.visit(TERMINAL, person("alice", signed_in_until=NOW + 5))
    world.now += 5
    with mock.patch.object(SessionPolicyResolver, "browser_role", side_effect=NoAnswerError("away")) as asked:
        assert await world.judge.judge(visit) == SIGNED_OUT
        world.session = None
        assert await world.judge.judge(visit) == SIGNED_OUT
    asked.assert_not_called()


async def test_a_guest_who_was_revoked_does_not_come_back_with_another_sign_in() -> None:
    world = World(visibility="public")
    guest = person("share:s1:guest", "viewer", None, signed_in_until=NOW + 5, claims={"iat": NOW - 10})
    visit = await world.visit(TERMINAL, guest)
    world.authz.revoke_share_viewers("s1", now=NOW)
    world.now += 5
    assert await world.judge.judge(visit) == LINK_ENDED


@pytest.mark.parametrize(
    ("link_s", "sign_in_s", "code"),
    # After the end of a link that nothing is left without, no browser comes back.
    [(5, 9, 4410), (9, 5, 4401), (5, 5, 4401)],
)
async def test_what_ends_first_decides(link_s: int, sign_in_s: int, code: int) -> None:
    world = World(visibility="private")
    world.tokens["s1"]["expires_at"] = NOW + link_s
    visit = await world.visit(TERMINAL, person("bob", signed_in_until=NOW + sign_in_s), DRIVES)
    assert world.judge.good_for_s(visit) == 5
    world.now += 5
    end = await world.judge.judge(visit)
    assert end is not None
    assert end.code == code


# --- the agent of a tunnel -------------------------------------------------------------


def agent(who: Principal = ALICE, *, own: bool = True) -> Visit:
    """Whoever runs the program of a tunnel. They have a name of their own where a proxy gives one."""
    return Visit("s1", AGENT, {"uterm_principal": who} | ({AGENT_TOKEN: "run"} if own else {}))


@pytest.mark.parametrize("how", ["revoked", "rotated", "there is none"])
async def test_an_agent_ends_when_its_token_is_taken_back(how: str) -> None:
    world = World()
    world.tokens["s1"] |= {"worker_token_hash": hash_token("run"), "expires_at": NOW + 5}
    runs = agent()
    assert world.judge.let_in(runs)
    assert not world.judge.lost(runs)
    # That its token expires is nothing to it, now or later.
    for passes_s in (0, 5, 5000):
        world.now += passes_s
        assert world.judge.good_for_s(runs) == math.inf
        assert not world.judge.lost(runs)
        assert await world.judge.judge(runs) is None
    if how == "revoked":
        del world.tokens["s1"]
    elif how == "rotated":
        world.tokens["s1"]["worker_token_hash"] = hash_token("another")
    else:
        del world.tokens["s1"]["worker_token_hash"]
    assert world.judge.lost(runs)
    end = await world.judge.judge(runs)
    assert end is not None
    assert (end.code, end.reason) == (4410, "the token of this tunnel is no longer valid")


async def test_nothing_else_is_an_agents_right() -> None:
    """Neither who somebody is, nor what may be seen of the session, lets it run a program."""
    world = World()
    world.tokens["s1"]["worker_token_hash"] = hash_token("run")
    guest = person("share:s1:guest", "viewer", None, claims={"iat": NOW - 10}, signed_in_until=NOW - 1)
    for runs in (agent(guest), agent(world.key())):
        world.authz.revoke_share_viewers("s1", now=NOW)
        for record in world.keys.list_keys():
            world.keys.revoke(record.key_id)
        world.session = None
        assert not world.judge.cut_off(runs)
        assert not world.judge.lost(runs)
        assert world.judge.good_for_s(runs) == math.inf
        assert await world.judge.judge(runs) is None


async def test_whoever_runs_every_tunnel_is_not_judged_by_the_token_of_one() -> None:
    assert not World().judge.let_in(agent(own=False))


@pytest.mark.parametrize("case", CORPUS["expiry_during_check"])
async def test_link_expiry_while_judging(case: dict[str, float]) -> None:
    world = World()
    visit = await world.visit(TERMINAL, ALICE, WATCHES)
    world.tokens["s1"]["expires_at"] = case["expires_s"]
    world.now = case["started_s"]
    visits = Visits(world.judge)
    patience = Patience()

    async def allow(*_args: Any, **_kwargs: Any) -> None:
        world.now = case["finished_s"]

    with mock.patch.object(world.judge, "_ask", side_effect=allow):
        assert await visits._look(visit, patience) == case["wait_s"]
        assert visit.end is None
        if case["wait_s"] == 0:
            assert await visits._look(visit, patience) == 60


async def test_expiry_while_judging_does_not_override_retry_backoff() -> None:
    world = World()
    visit = await world.visit(TERMINAL, ALICE, WATCHES)
    world.tokens["s1"]["expires_at"] = NOW + 1

    async def unavailable(*_args: Any, **_kwargs: Any) -> None:
        world.now = NOW + 2
        raise NoAnswerError

    with mock.patch.object(world.judge, "_ask", side_effect=unavailable):
        assert await Visits(world.judge)._look(visit, Patience()) == 1
