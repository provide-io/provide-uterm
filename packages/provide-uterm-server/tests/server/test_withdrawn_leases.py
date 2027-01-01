#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A lease that was taken over HTTP is watched for as long as it is held."""

from __future__ import annotations

import asyncio
import math
import time
from collections.abc import Callable
from types import SimpleNamespace
from typing import Any

import pytest

from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes import lease_end
from provide.uterm.server.withdrawal import CHANGED, End, Visit, Visits


class Judge:
    verdict: End | None = None

    def let_in(self, _visit: Visit) -> bool:
        return True

    def lost(self, _visit: Visit) -> bool:
        return False

    cut_off = lost

    def wall_time(self) -> float:
        return 0.0

    def good_for_s(self, _visit: Visit, _since_s: float | None = None) -> float:
        return math.inf

    async def judge(self, _visit: Visit) -> End | None:
        return self.verdict


class Hub:
    """Holds one lease for each worker."""

    def __init__(self) -> None:
        self.leases: dict[str, Any] = {}
        self.registry = self
        self.taken_back: list[tuple[str, str]] = []

    def get(self, worker_id: str) -> Any:
        return SimpleNamespace(hijack_session=self.leases[worker_id]) if worker_id in self.leases else None

    def take(self, hijack_id: str, *, lasts_s: float = 60.0) -> None:
        self.leases["w1"] = SimpleNamespace(
            hijack_id=hijack_id, owner="me", lease_expires_at=time.monotonic() + lasts_s
        )

    async def release_rest_hijack(self, worker_id: str, hijack_id: str) -> tuple[bool, bool]:
        self.taken_back.append((worker_id, hijack_id))
        self.leases[worker_id] = None
        return False, False


@pytest.fixture
def hub() -> Any:
    return Hub()


@pytest.fixture
def visits() -> Visits:
    return Visits(Judge())


def _request(visits: Any, **state: Any) -> Any:
    return SimpleNamespace(scope={"app": SimpleNamespace(state=SimpleNamespace(uterm_visits=visits)), "state": state})


async def _soon(holds: Callable[[], Any]) -> None:
    async with asyncio.timeout(5):
        while not holds():
            await asyncio.sleep(0.001)


async def test_it_is_taken_back_with_the_right_to_it(hub: Any, visits: Visits) -> None:
    hub.take("h1")
    request = _request(visits, uterm_principal="alice")
    await lease_end.end_with_the_right(hub, request, "w1", "h1")
    [visit] = visits.of("w1")
    assert (visit.door, visit.state) == ("lease", {"uterm_principal": "alice", "uterm_hijack_id": "h1"})
    # The request goes on without it.
    assert visit.state is not request.scope["state"]
    await asyncio.sleep(0.01)
    assert (hub.taken_back, visits.of("w1")) == ([], [visit])
    visits._judge.verdict = CHANGED  # type: ignore[attr-defined]
    visits.session_changed("w1")
    await _soon(lambda: not visits.of("w1"))
    assert hub.taken_back == [("w1", "h1")]


async def test_what_changed_while_it_was_taken_counts(hub: Any, visits: Visits) -> None:
    visits._judge.verdict = CHANGED  # type: ignore[attr-defined]
    hub.take("h1")
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h1")
    await _soon(lambda: hub.taken_back)
    assert hub.taken_back == [("w1", "h1")]


@pytest.mark.parametrize("how", ["released", "expired", "another", "no worker"])
async def test_one_that_is_over_is_not_watched_any_more(hub: Any, visits: Visits, how: str) -> None:
    hub.take("h1", lasts_s=0.05 if how == "expired" else 60.0)
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h1")
    [visit] = visits.of("w1")
    await asyncio.sleep(0.06)
    if how == "released":
        hub.leases["w1"] = None
    elif how == "another":
        hub.take("h2")
    elif how == "no worker":
        hub.leases.clear()
    # Told by the session, or found out when the next lease is taken.
    visits.session_changed("w1")
    await _soon(lambda: not visits.of("w1"))
    assert (visit.end, hub.taken_back) == (None, [])


async def test_the_next_lease_takes_the_place_of_the_last(hub: Any, visits: Visits) -> None:
    terminal = visits.open("w1", "terminal", {})
    hub.take("h1")
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h1")
    first = visits.of("w1")[1]
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h1")
    # One that is held is not given up for another.
    assert len(visits.of("w1")) == 3
    hub.take("h2")
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h2")
    assert len(visits.of("w1")) == 2
    assert terminal in visits.of("w1")
    assert first not in visits.of("w1")
    for visit in visits:
        visits.close(visit)


async def test_one_that_is_over_when_its_right_ends_is_not_taken_back(hub: Any, visits: Visits) -> None:
    hub.take("h1")
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h1")
    [visit] = visits.of("w1")
    hub.take("h2")
    visit.finish(CHANGED)
    await _soon(lambda: not visits.of("w1"))
    assert hub.taken_back == []


@pytest.mark.parametrize(
    "scope",
    [
        {},
        {"app": SimpleNamespace()},
        {"app": SimpleNamespace(state=SimpleNamespace())},
        {"app": SimpleNamespace(state=SimpleNamespace(uterm_visits="something else"))},
    ],
)
async def test_without_a_server_around_it_nothing_is_watched(hub: Any, scope: Any) -> None:
    hub.take("h1")
    await lease_end.end_with_the_right(hub, SimpleNamespace(scope=scope), "w1", "h1")  # type: ignore[arg-type]
    assert hub.taken_back == []


async def test_a_request_that_says_nothing_of_itself_is_watched_too(hub: Any, visits: Visits) -> None:
    hub.take("h1")
    request = _request(visits)
    del request.scope["state"]
    await lease_end.end_with_the_right(hub, request, "w1", "h1")
    [visit] = visits.of("w1")
    assert visit.state == {"uterm_hijack_id": "h1"}
    visits.close(visit)


async def test_what_takes_it_back_is_kept_until_it_has(hub: Any, visits: Visits) -> None:
    unheard: list[Any] = []
    asyncio.get_running_loop().set_exception_handler(lambda _loop, context: unheard.append(context))
    hub.take("h1")
    await lease_end.end_with_the_right(hub, _request(visits), "w1", "h1")
    [visit] = visits.of("w1")
    assert not lease_end._ending
    visit.finish(CHANGED)
    [taking] = lease_end._ending
    await taking
    await asyncio.sleep(0)
    assert (lease_end._ending, unheard, hub.taken_back) == (set(), [], [("w1", "h1")])


def test_a_lease_is_over_at_its_very_end(hub: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    hub.leases["w1"] = SimpleNamespace(hijack_id="h1", lease_expires_at=50.0)
    now = 49.9
    monkeypatch.setattr(lease_end.time, "monotonic", lambda: now)
    assert lease_end._lease(hub, "w1", "h1") is hub.leases["w1"]
    now = 50.0
    assert lease_end._lease(hub, "w1", "h1") is None


# --- a newer sign-in ----------------------------------------------------------------------


def _signed_in(until: float | None, *, name: str = "ann", tenant: str | None = "acme", **claims: Any) -> Principal:
    return Principal(name, tenant_id=tenant, claims=claims, signed_in_until=until)


FIRST = _signed_in(10.0, iss="one")


@pytest.mark.parametrize(
    ("used_by", "carries"),
    [
        (_signed_in(11.0, iss="one"), True),
        (_signed_in(11.0, iss="one", scope="more"), True),
        (_signed_in(10.0, iss="one"), False),
        (_signed_in(9.0, iss="one"), False),
        # Nobody can say that this is a newer one.
        (_signed_in(None, iss="one"), False),
        (_signed_in(11.0, iss="another"), False),
        (_signed_in(11.0), False),
        (_signed_in(11.0, iss="one", name="bob"), False),
        (_signed_in(11.0, iss="one", tenant="globex"), False),
        (_signed_in(11.0, iss="one", tenant=None), False),
    ],
)
async def test_a_lease_lasts_as_long_as_the_newest_sign_in_of_whoever_has_it(
    hub: Any, visits: Visits, used_by: Principal, carries: bool
) -> None:
    hub.take("h1")
    visits.open("w1", "terminal", {})
    await lease_end.end_with_the_right(hub, _request(visits, uterm_principal=FIRST, link="old"), "w1", "h1")
    lease = visits.of("w1")[1]
    await _soon(lambda: not lease.changed.is_set())
    came_with = {"uterm_principal": used_by, "more": "new"}
    lease_end.carry_over(_request(visits, **came_with), "w1", "h1")
    before = {"uterm_principal": FIRST, "link": "old"}
    assert lease.state == (came_with if carries else before) | {"uterm_hijack_id": "h1"}
    # It is judged by the new one at once.
    assert lease.changed.is_set() is carries


async def test_a_sign_in_whose_end_was_not_known_is_not_followed_by_one_that_has_one() -> None:
    assert not FIRST.outlasts(_signed_in(None, iss="one"))


async def test_another_lease_is_not_carried_over(hub: Any, visits: Visits) -> None:
    hub.take("h1")
    await lease_end.end_with_the_right(hub, _request(visits, uterm_principal=FIRST), "w1", "h1")
    # Nobody signs in with this one.
    lease_end.carry_over(_request(visits), "w1", "h1")
    [lease] = visits.of("w1")
    newer = _request(visits, uterm_principal=_signed_in(11.0, iss="one"))
    for worker_id, hijack_id in (("w1", "h2"), ("w2", "h1")):
        lease_end.carry_over(newer, worker_id, hijack_id)
        assert lease.state["uterm_principal"] is FIRST


@pytest.mark.parametrize(
    "scope",
    [
        {},
        {"state": {"uterm_principal": FIRST}},
        {"app": SimpleNamespace(state=SimpleNamespace(uterm_visits=Visits(Judge())))},
    ],
)
async def test_nothing_is_carried_over_where_nobody_signs_in(scope: Any) -> None:
    lease_end.carry_over(SimpleNamespace(scope=scope), "w1", "h1")  # type: ignore[arg-type]


async def test_a_request_without_a_name_carries_nothing_over(hub: Any, visits: Visits) -> None:
    hub.take("h1")
    await lease_end.end_with_the_right(hub, _request(visits, uterm_principal=FIRST), "w1", "h1")
    [lease] = visits.of("w1")
    lease_end.carry_over(_request(visits), "w1", "h1")
    lease_end.carry_over(_request(None, uterm_principal=_signed_in(11.0, iss="one")), "w1", "h1")
    assert lease.state["uterm_principal"] is FIRST
