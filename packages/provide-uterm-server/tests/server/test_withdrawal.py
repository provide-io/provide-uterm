#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""When whatever is open is judged again, and when it ends."""

from __future__ import annotations

import asyncio
import math
from collections.abc import AsyncIterator, Callable
from typing import Any
from unittest import mock

import pytest

from provide.uterm.server import withdrawal
from provide.uterm.server.withdrawal import (
    CHANGED,
    LINK_ENDED,
    UNANSWERED,
    End,
    NoAnswerError,
    Patience,
    Visit,
    Visits,
)

# --- without an answer ------------------------------------------------------------


def test_it_is_asked_again_after_longer_and_longer_pauses_for_five_minutes() -> None:
    now = 1000.0
    patience = Patience(lambda: now)
    pauses = []
    for _ in range(12):
        pauses.append(patience.pause())
        now += pauses[-1] or 0
    # Enough is enough, until there is an answer.
    assert pauses == [1, 2, 4, 8, 16, 32, 60, 60, 60, 57, None, None]
    assert now == 1300.0
    patience.answered()
    assert [patience.pause(), patience.pause()] == [1, 2]


def test_the_time_that_asking_takes_counts() -> None:
    now = 0.0
    patience = Patience(lambda: now)
    assert patience.pause() == 1
    now = 299.5
    assert patience.pause() == 0.5
    now = 300.0
    assert patience.pause() is None
    now = 1000.0
    assert patience.pause() is None


# --- the visits ---------------------------------------------------------------------


class Judge:
    """Its verdicts are whatever a test says."""

    def __init__(self) -> None:
        self.is_let_in = True
        self.is_lost = self.is_cut_off = False
        self.good_for = math.inf
        self.verdict: End | Exception | None = None
        self.while_judging: Callable[[], None] = lambda: None
        self.judged: list[Visit] = []

    def let_in(self, visit: Visit) -> bool:
        assert isinstance(visit, Visit)
        return self.is_let_in

    def lost(self, visit: Visit) -> bool:
        assert isinstance(visit, Visit)
        return self.is_lost

    def cut_off(self, visit: Visit) -> bool:
        assert isinstance(visit, Visit)
        return self.is_cut_off

    def wall_time(self) -> float:
        return 0.0

    def good_for_s(self, visit: Visit, _since_s: float | None = None) -> float:
        assert isinstance(visit, Visit)
        return self.good_for

    async def judge(self, visit: Visit) -> End | None:
        self.judged.append(visit)
        verdict = self.verdict
        self.while_judging()
        await asyncio.sleep(0)
        if isinstance(verdict, Exception):
            raise verdict
        return verdict


@pytest.fixture
def judge() -> Judge:
    return Judge()


@pytest.fixture
async def visits(judge: Judge) -> AsyncIterator[Visits]:
    visits = Visits(judge)
    yield visits
    for visit in visits:
        visits.close(visit)


async def _soon(holds: Callable[[], Any]) -> None:
    async with asyncio.timeout(5):
        while not holds():
            await asyncio.sleep(0.001)


async def _idle() -> None:
    for _ in range(20):
        await asyncio.sleep(0)


def test_who_is_at_the_door(visits: Visits) -> None:
    state: dict[str, Any] = {}
    visit = visits.open("s1", "terminal", state)
    assert (visit.session_id, visit.door, visit.end, visit.is_gone()) == ("s1", "terminal", None, False)
    assert visit.state is state


async def test_what_is_logged(judge: Judge, visits: Visits) -> None:
    now = 0.0
    visits._clock = lambda: now
    judge.verdict = NoAnswerError("admin: a word that is not for the log")
    unanswered, ended = visits.open("s1", "terminal", {}), visits.open("s2", "reader", {})
    with mock.patch.object(withdrawal, "logger") as logger:
        visits.session_changed("s1")
        await visits.settle(unanswered)
        judge.verdict = LINK_ENDED
        visits.session_changed("s2")
        await visits.settle(ended)
        [warned], [informed] = logger.warning.mock_calls, logger.info.mock_calls
    assert warned == mock.call(
        "withdrawal_no_answer session_id=%s door=%s error=%s again_in_s=%s", "s1", "terminal", "NoAnswerError", 1.0
    )
    assert informed == mock.call("withdrawal_ended session_id=%s door=%s code=%d", "s2", "reader", 4410)


async def test_whoever_was_let_in_is_not_judged_before_something_changes(judge: Judge, visits: Visits) -> None:
    visit = visits.open("s1", "terminal", {})
    await visits.settle(visit)
    await visits.settle(visit)
    await _idle()
    assert judge.judged == []
    visits.session_changed("other")
    await _idle()
    assert judge.judged == []
    visits.session_changed("s1")
    await _soon(lambda: judge.judged)
    assert (judge.judged, visit.end) == ([visit], None)
    judge.verdict = CHANGED
    visits.session_changed("s1")
    async with asyncio.timeout(5):
        await visit.ended.wait()
    assert visit.end is CHANGED


async def test_whoever_was_not_let_in_is_not_watched(judge: Judge, visits: Visits) -> None:
    judge.is_let_in = False
    visit = visits.open("s1", "terminal", {})
    visits.session_changed("s1")
    await visits.settle(visit)
    assert (visit.watch, judge.judged) == (None, [])


@pytest.mark.parametrize("why", ["changed", "lost", "cut off"])
@pytest.mark.parametrize("verdict", [None, CHANGED])
async def test_nothing_goes_out_before_what_changed_at_the_door_was_judged(
    judge: Judge, visits: Visits, why: str, verdict: End | None
) -> None:
    visit = visits.open("s1", "terminal", {})
    if why == "changed":
        visits.session_changed("s1")
    judge.is_lost, judge.is_cut_off = why == "lost", why == "cut off"
    judge.verdict = verdict
    # Whoever asks second waits for the same verdict.
    await asyncio.gather(visits.settle(visit), visits.settle(visit))
    assert (judge.judged, visit.end, visit.watch is None) == ([visit], verdict, verdict is not None)
    await visits.settle(visit)
    assert judge.judged == [visit]


async def test_what_changes_while_it_is_judged_is_judged_too(judge: Judge, visits: Visits) -> None:
    visit = visits.open("s1", "terminal", {})
    await visits.settle(visit)

    def meanwhile() -> None:
        if judge.verdict is None:
            judge.verdict = CHANGED
            visits.session_changed("s1")

    judge.while_judging = meanwhile
    visits.session_changed("s1")
    await _soon(lambda: visit.end)
    assert (len(judge.judged), visit.end) == (2, CHANGED)


async def test_it_is_judged_again_by_the_clock(judge: Judge, visits: Visits) -> None:
    with mock.patch.object(withdrawal, "RECHECK_EVERY_S", 0.01):
        visit = visits.open("s1", "terminal", {})
        await visits.settle(visit)
        await _soon(lambda: len(judge.judged) >= 3)
        judge.verdict = CHANGED
        await _soon(lambda: visit.end)


async def test_what_expires_is_judged_when_it_does(judge: Judge, visits: Visits) -> None:
    judge.good_for = 0.02
    judge.verdict = LINK_ENDED
    visit = visits.open("s1", "terminal", {})
    await visits.settle(visit)
    assert visit.end is None
    async with asyncio.timeout(5):
        await visit.ended.wait()
    assert visit.end is LINK_ENDED


async def test_what_expires_while_nobody_answers_is_judged_when_it_does(judge: Judge, visits: Visits) -> None:
    with mock.patch.object(withdrawal, "FIRST_RETRY_S", 30.0):
        visit = visits.open("s1", "terminal", {})
        await visits.settle(visit)
        judge.verdict, judge.good_for = NoAnswerError("admin"), 0.02
        visits.session_changed("s1")
        await _soon(lambda: len(judge.judged) >= 2)


@pytest.mark.parametrize("what", ["expires", "clock"])
async def test_what_waits_before_it_is_let_in_is_looked_at_in_time(judge: Judge, visits: Visits, what: str) -> None:
    every_s = 0.01 if what == "clock" else 60.0
    judge.good_for = 0.01 if what == "expires" else math.inf
    with mock.patch.object(withdrawal, "RECHECK_EVERY_S", every_s):
        waits, gone = visits.open("s1", "request", {}), visits.open("s1", "request", {})
        visits.look_again_in_time(waits)
        visits.look_again_in_time(gone)
        assert not waits.changed.is_set()
        # Nobody looks after one that is over.
        visits.close(gone)
        async with asyncio.timeout(5):
            await waits.changed.wait()
        await asyncio.sleep(0.02)
    assert not gone.changed.is_set()


async def test_silence_is_borne_and_a_no_after_it_ends_at_once(judge: Judge, visits: Visits) -> None:
    now = 0.0
    visits._clock = lambda: now
    with mock.patch.object(withdrawal, "FIRST_RETRY_S", 0.001):
        visit = visits.open("s1", "terminal", {})
        await visits.settle(visit)
        judge.verdict = RuntimeError("whatever went wrong")
        visits.session_changed("s1")
        await _soon(lambda: len(judge.judged) >= 3)
        assert visit.end is None
        now = 299.0
        judge.verdict = None
        await _soon(lambda: judge.judged[-1:] and len(judge.judged) >= 4)
        await _idle()
        # That was an answer: the five minutes begin anew.
        judge.verdict, now = NoAnswerError("admin"), 400.0
        visits.session_changed("s1")
        seen = len(judge.judged)
        await _soon(lambda: len(judge.judged) >= seen + 2)
        assert visit.end is None
        now, judge.verdict = 500.0, CHANGED
        await _soon(lambda: visit.end)
        assert visit.end is CHANGED


async def test_silence_that_lasts_ends_it(judge: Judge, visits: Visits) -> None:
    now = 0.0
    visits._clock = lambda: now
    judge.verdict = NoAnswerError("admin")
    with mock.patch.object(withdrawal, "FIRST_RETRY_S", 0.001):
        visit = visits.open("s1", "terminal", {})
        await visits.settle(visit)
        visits.session_changed("s1")
        await _soon(lambda: len(judge.judged) >= 2)
        now = 300.0
        await _soon(lambda: visit.end)
    assert visit.end is UNANSWERED
    assert (visit.end.code, visit.end.reason) == (4403, "your access to this session cannot be checked")


async def test_a_session_that_is_made_ends_what_is_open_under_its_id(judge: Judge, visits: Visits) -> None:
    before, elsewhere = visits.open("s1", "terminal", {}), visits.open("s2", "terminal", {})
    visits.session_created("s1")
    assert (before.end, elsewhere.end) == (CHANGED, None)
    assert judge.judged == []


async def test_only_what_a_withdrawn_right_opened_is_judged(judge: Judge, visits: Visits) -> None:
    keeps, loses = visits.open("s1", "terminal", {}), visits.open("s2", "terminal", {})
    judge.lost = lambda visit: visit is loses  # type: ignore[method-assign]
    visits.right_withdrawn()
    assert (keeps.changed.is_set(), loses.changed.is_set()) == (False, True)


async def test_revoked_viewers_are_ended_at_once_and_counted_once(judge: Judge, visits: Visits) -> None:
    viewers = [visits.open("s1", door, {}) for door in ("terminal", "reader")]
    other, elsewhere = visits.open("s1", "terminal", {}), visits.open("s2", "terminal", {})
    judge.cut_off = lambda visit: visit is not other  # type: ignore[method-assign]
    assert visits.viewers_revoked("s1") == viewers
    assert [visit.end for visit in (*viewers, other, elsewhere)] == [LINK_ENDED, LINK_ENDED, None, None]
    assert visits.viewers_revoked("s1") == []


async def test_what_is_over_is_forgotten(judge: Judge, visits: Visits) -> None:
    told: list[str] = []
    one, two = visits.open("s1", "terminal", {}), visits.open("s1", "terminal", {})
    one.when_over.append(lambda: told.append("one"))
    await visits.settle(one)
    watch = one.watch
    assert watch is not None
    visits.close(one)
    visits.close(one)
    assert (told, visits.of("s1"), list(visits)) == (["one"], [two], [two])
    with pytest.raises(asyncio.CancelledError):
        await watch
    visits.close(two)
    visits.close(two)
    assert (visits.of("s1"), visits._open) == ([], {})


async def test_what_nobody_closes_is_forgotten_once_it_is_gone(judge: Judge, visits: Visits) -> None:
    visit = visits.open("s1", "lease", {})
    await visits.settle(visit)
    visit.is_gone = lambda: True
    visits.session_changed("s1")
    await _soon(lambda: not visits.of("s1"))
    assert judge.judged == []


async def test_it_ends_once(visits: Visits) -> None:
    visit, told = visits.open("s1", "terminal", {}), []
    visit.when_ended.append(lambda: told.append(visit.end))
    assert visit.finish(LINK_ENDED) is True
    assert visit.finish(CHANGED) is False
    assert (visit.end, told, visit.ended.is_set()) == (LINK_ENDED, [LINK_ENDED], True)


def test_what_the_other_end_is_told() -> None:
    assert (LINK_ENDED.code, LINK_ENDED.reason) == (4410, "viewer access revoked")
    assert (CHANGED.code, CHANGED.reason) == (4403, "your access to this session has changed")
    for end in (LINK_ENDED, CHANGED, UNANSWERED):
        assert (end.status, end.detail) == (403, "insufficient privileges")
