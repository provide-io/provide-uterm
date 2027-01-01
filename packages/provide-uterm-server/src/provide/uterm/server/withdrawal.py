#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What is open with a right, and ends with it.

A terminal, a console, an event stream, a request that waits, a lease and the
agent of a tunnel were each let in once. Every one of them is a :class:`Visit`, and :class:`Visits` has
it judged again when something about its session, its link or its key changes,
when a sign-in runs out, and every :data:`RECHECK_EVERY_S` for what changes elsewhere: in a policy engine,
or by the clock. Whoever has less left than they were let in with is ended, and
comes back with what they may.

A judge that gets no answer has not heard a no. It is asked again after longer
and longer pauses, and only when there was no answer at all for
:data:`GIVE_UP_AFTER_S` does what it should have judged end (:class:`Patience`).

Nothing here knows how a visit is ended: ``server.app.open_doors`` does that for
sockets and requests, ``server.bridge.routes.lease_end`` for leases.
"""

from __future__ import annotations

import asyncio
import time
from contextlib import suppress
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Protocol

from provide.telemetry import get_logger

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

logger = get_logger(__name__)

#: Where a connection's state has the visit that it is.
VISIT = "uterm_visit"

#: How long whatever is open goes unjudged at most.
RECHECK_EVERY_S = 60.0
#: How long nobody answers before everything ends that depends on the answer.
GIVE_UP_AFTER_S = 300.0
FIRST_RETRY_S = 1.0

#: The link that opened this is good no more. 4410 echoes HTTP 410 Gone: the
#: grant existed, exists no longer, and nothing is gained by connecting again.
LINK_ENDED_CLOSE_CODE = 4410
# Generic on purpose: whoever embeds this knows why and can say so.
LINK_ENDED_REASON = "viewer access revoked"
#: The token that an agent runs its tunnel with is good no more.
TUNNEL_ENDED_REASON = "the token of this tunnel is no longer valid"
#: They may do less than what this was opened for. 4403 echoes HTTP 403; to
#: connect again gives them what is left.
CHANGED_CLOSE_CODE = 4403
CHANGED_REASON = "your access to this session has changed"
UNANSWERED_REASON = "your access to this session cannot be checked"
#: The sign-in has run out that this was opened with. 4401 echoes HTTP 401: come
#: back, and sign in anew.
SIGNED_OUT_CLOSE_CODE = 4401
SIGNED_OUT_REASON = "your sign-in has ended"


class NoAnswerError(Exception):
    """Whoever knows whether a visit may go on did not say."""


@dataclass(frozen=True, slots=True)
class End:
    """How a visit ends: the close of a socket, or the refusal of a request."""

    code: int
    reason: str
    status: int = 403
    detail: str = "insufficient privileges"


LINK_ENDED = End(LINK_ENDED_CLOSE_CODE, LINK_ENDED_REASON)
CHANGED = End(CHANGED_CLOSE_CODE, CHANGED_REASON)
UNANSWERED = End(CHANGED_CLOSE_CODE, UNANSWERED_REASON)
TUNNEL_ENDED = End(LINK_ENDED_CLOSE_CODE, TUNNEL_ENDED_REASON)
SIGNED_OUT = End(SIGNED_OUT_CLOSE_CODE, SIGNED_OUT_REASON, 401, "authentication required")


class Patience:
    """How long to go on without an answer."""

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        self._clock = clock
        self.answered()

    def answered(self) -> None:
        """There was one, and all is forgotten."""
        self._silent_since: float | None = None

    def pause(self) -> float | None:
        """How long to wait before asking again, after no answer; None once it is enough."""
        now = self._clock()
        if self._silent_since is None:
            self._silent_since, self._pause = now, FIRST_RETRY_S
        left = self._silent_since + GIVE_UP_AFTER_S - now
        if left <= 0:
            return None
        pause, self._pause = min(self._pause, left), min(self._pause * 2, RECHECK_EVERY_S)
        return pause


class Visit:
    """One thing that is open."""

    def __init__(self, session_id: str, door: str, state: dict[str, Any]) -> None:
        self.session_id = session_id
        self.door = door
        # The state of the connection or request: who it is, and as what they were let in.
        self.state = state
        self.ended = asyncio.Event()
        self.end: End | None = None
        # Something has changed that it has not been judged by.
        self.changed = asyncio.Event()
        self.watch: asyncio.Task[None] | None = None
        self.settling = asyncio.Lock()
        # Whether nothing is open any more, for what nobody closes.
        self.is_gone: Callable[[], bool] = lambda: False
        # Called when it is ended, for what does not wait for ``ended``.
        self.when_ended: list[Callable[[], None]] = []
        # Called once when the visit is over, however it ended.
        self.when_over: list[Callable[[], None]] = []

    def finish(self, end: End) -> bool:
        """End it now. False if it was ended before, which is how it stays."""
        if self.end is not None:
            return False
        self.end = end
        self.ended.set()
        self.changed.set()
        for told in self.when_ended:
            told()
        return True


class Judge(Protocol):
    """Knows what is left of a right."""

    def let_in(self, visit: Visit) -> bool:
        """Whether it has been decided that *visit* may be."""

    def lost(self, visit: Visit) -> bool:
        """Whether the link, the key or the sign-in that opened *visit* is good no more; nobody has to be asked."""

    def cut_off(self, visit: Visit) -> bool:
        """Whether *visit* is a viewer's of the session whose tokens were revoked."""

    def wall_time(self) -> float:
        """Current time on the same clock as link, key and sign-in deadlines."""

    def good_for_s(self, visit: Visit, since_s: float | None = None, /) -> float:
        """Seconds until the next expiry, or zero if it elapsed since a successful check began."""

    async def judge(self, visit: Visit) -> End | None:
        """How *visit* ends, if it does.

        Raises :class:`NoAnswerError`, or whatever else kept it from finding out.
        """


class Visits:
    """Everything that is open."""

    def __init__(self, judge: Judge, *, clock: Callable[[], float] = time.monotonic) -> None:
        self._judge = judge
        self._clock = clock
        self._open: dict[str, dict[Visit, None]] = {}

    def __iter__(self) -> Iterator[Visit]:
        return (visit for visits in list(self._open.values()) for visit in list(visits))

    def of(self, session_id: str) -> list[Visit]:
        return list(self._open.get(session_id, ()))

    # -- coming and going -------------------------------------------------

    def open(self, session_id: str, door: str, state: dict[str, Any]) -> Visit:
        """Somebody is at the door. From here on no change goes past them."""
        visit = Visit(session_id, door, state)
        self._open.setdefault(session_id, {}).setdefault(visit)
        return visit

    async def settle(self, visit: Visit) -> None:
        """Have *visit* watched from now on, if it was let in.

        Nothing that changed while it was decided is lost: then it is judged
        once more before anything goes out to it.
        """
        async with visit.settling:
            if visit.watch is not None or visit.end is not None or not self._judge.let_in(visit):
                return
            patience = Patience(self._clock)
            wait_s = self._until_next(visit, RECHECK_EVERY_S)
            if visit.changed.is_set() or self._judge.lost(visit) or self._judge.cut_off(visit):
                wait_s = await self._look(visit, patience)
            if visit.end is not None:
                return
            visit.watch = asyncio.create_task(self._keep_watching(visit, patience, wait_s))

    def look_again_in_time(self, visit: Visit) -> None:
        """It is known who is there, and they may wait for long before anything is said to them."""
        wait_s = self._until_next(visit, RECHECK_EVERY_S)
        visit.when_over.append(asyncio.get_running_loop().call_later(wait_s, visit.changed.set).cancel)

    def close(self, visit: Visit) -> None:
        """It is over."""
        visits = self._open.get(visit.session_id, {})
        if visit not in visits:
            return
        del visits[visit]
        if not visits:
            del self._open[visit.session_id]
        if visit.watch is not None:
            visit.watch.cancel()
        for told in visit.when_over:
            told()

    # -- what changes ------------------------------------------------------

    def session_changed(self, session_id: str) -> None:
        """The session, or the links to it, are not what they were."""
        for visit in self.of(session_id):
            visit.changed.set()

    def session_created(self, session_id: str) -> None:
        """What was open is of another session, that had this id before."""
        for visit in self.of(session_id):
            visit.finish(CHANGED)

    def right_withdrawn(self) -> None:
        """Something is good no more that may have opened anything, such as an API key."""
        for visit in self:
            if self._judge.lost(visit):
                visit.changed.set()

    def viewers_revoked(self, session_id: str) -> list[Visit]:
        """End what viewers have open whose tokens were just revoked; which that is."""
        return [visit for visit in self.of(session_id) if self._judge.cut_off(visit) and visit.finish(LINK_ENDED)]

    # -- judging -----------------------------------------------------------

    def _until_next(self, visit: Visit, pause_s: float) -> float:
        return min(pause_s, self._judge.good_for_s(visit))

    async def _keep_watching(self, visit: Visit, patience: Patience, wait_s: float) -> None:
        while visit.end is None:
            with suppress(TimeoutError):
                async with asyncio.timeout(wait_s):
                    await visit.changed.wait()
            if visit.is_gone():
                self.close(visit)
                return
            wait_s = await self._look(visit, patience)

    async def _look(self, visit: Visit, patience: Patience) -> float:
        """Judge *visit*, and end it if that is the verdict; how long until the next time."""
        # Before anybody is asked: what changes meanwhile is asked about again.
        visit.changed.clear()
        started_s = self._judge.wall_time()
        try:
            end = await self._judge.judge(visit)
        except Exception as exc:
            pause = patience.pause()
            logger.warning(
                "withdrawal_no_answer session_id=%s door=%s error=%s again_in_s=%s",
                visit.session_id,
                visit.door,
                type(exc).__name__,
                pause,
            )
            if pause is None:
                visit.finish(UNANSWERED)
            return self._until_next(visit, pause or RECHECK_EVERY_S)
        patience.answered()
        if end is not None and visit.finish(end):
            logger.info("withdrawal_ended session_id=%s door=%s code=%d", visit.session_id, visit.door, end.code)
        # A successful decision can predate an expiry that happened while
        # awaiting policy. Retry it immediately, preserving the error backoff above.
        return min(RECHECK_EVERY_S, self._judge.good_for_s(visit, started_s))
