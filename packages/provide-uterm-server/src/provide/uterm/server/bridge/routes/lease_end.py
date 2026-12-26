#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The end of a hijack lease that was taken over HTTP: by whoever releases it, or with the right to it."""

from __future__ import annotations

import asyncio
import time
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.server.withdrawal import Visits

if TYPE_CHECKING:
    from starlette.requests import Request

    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.bridge.models import HijackSession

logger = get_logger(__name__)

LEASE = "lease"
#: Where a lease that is watched has its id.
_HIJACK_ID = "uterm_hijack_id"


async def end_lease(hub: TermHub, worker_id: str, lease: HijackSession) -> bool:
    """Take *lease* back and let the worker go on, unless somebody else holds it. False if it had ended."""
    released, should_resume = await hub.release_rest_hijack(worker_id, lease.hijack_id)
    if not released:
        return False
    if should_resume and await hub.check_still_hijacked(worker_id):
        # Re-check under lock: a concurrent hijack_acquire may have written a
        # new session between release_rest_hijack and _send_worker below.
        should_resume = False
    if should_resume:
        await hub.send_worker_if_unowned(
            worker_id, {"type": "control", "action": "resume", "owner": lease.owner, "lease_s": 0, "ts": time.time()}
        )
    # Always notify subscribers (e.g. bbsbot SwarmManager's bot.is_hijacked
    # mirror) that THIS rest hijack is gone, regardless of whether a
    # ``resume`` worker-frame was sent. ``should_resume`` only gates the
    # worker-frame because a concurrent dashboard hijack or new REST
    # acquire wants the worker to stay paused — but our specific REST
    # lease IS released either way. Pre-fix, ``notify_hijack_changed``
    # sat inside the ``if should_resume`` block, leaving downstream
    # mirrors stuck on ``is_hijacked=True``. bbsbot then 409'd the next
    # ``/swarm/compare/acquire`` with "Worker is already hijacked" even
    # though the actual hub state had no REST session (caught in
    # uwarp 2026-05-24 compare-iter wedge cycles).
    hub.notify_hijack_changed(worker_id, enabled=False, owner=None)
    hub.metric("hijack_releases_total")
    logger.info("rest_release_ok worker_id=%s hijack_id=%s owner=%s", worker_id, lease.hijack_id, lease.owner)
    await hub.append_event(worker_id, "hijack_released", {"hijack_id": lease.hijack_id, "owner": lease.owner})
    await hub.broadcast_hijack_state(worker_id)
    await hub.prune_if_idle(worker_id)
    return True


def _visits(request: Request) -> Visits | None:
    visits = getattr(getattr(request.scope.get("app"), "state", None), "uterm_visits", None)
    return visits if isinstance(visits, Visits) else None


def carry_over(request: Request, worker_id: str, hijack_id: str) -> None:
    """Have the lease last as long as the sign-in of *request*, if it is a newer one of whoever has the lease.

    The lease is from now on held with all that came with *request*, which was let in
    to drive the session: a link that came with the sign-in before counts no more.
    """
    visits, state = _visits(request), request.scope.get("state", {})
    newer = state.get("uterm_principal")
    for visit in () if visits is None or newer is None else visits.of(worker_id):
        if visit.state.get(_HIJACK_ID) == hijack_id and newer.outlasts(visit.state["uterm_principal"]):
            visit.state = dict(state) | {_HIJACK_ID: hijack_id}
            visit.changed.set()


async def end_with_the_right(hub: TermHub, request: Request, worker_id: str, hijack_id: str) -> None:
    """Have the lease end when whoever took it with *request* may no longer drive the session."""
    visits = _visits(request)
    if visits is None:
        return
    for other in visits.of(worker_id):
        if other.door == LEASE and other.is_gone():
            visits.close(other)
    # A copy: the request is over, and the lease is not.
    visit = visits.open(worker_id, LEASE, dict(request.scope.get("state", {})) | {_HIJACK_ID: hijack_id})
    ending: set[asyncio.Task[None]] = set()

    async def take_back() -> None:
        lease = _lease(hub, worker_id, hijack_id)
        if lease is not None:
            await end_lease(hub, worker_id, lease)
        visits.close(visit)

    def ended() -> None:
        task = asyncio.create_task(take_back())
        ending.add(task)
        task.add_done_callback(ending.discard)

    visit.is_gone = lambda: _lease(hub, worker_id, hijack_id) is None
    visit.when_ended.append(ended)
    await visits.settle(visit)
    # Something may have changed while the lease was being taken.
    visit.changed.set()


def _lease(hub: TermHub, worker_id: str, hijack_id: str) -> HijackSession | None:
    """The lease of that id, if it is still held."""
    state: Any = hub.registry.get(worker_id)
    lease: HijackSession | None = None if state is None else state.hijack_session
    held = lease is not None and lease.hijack_id == hijack_id and lease.lease_expires_at > time.monotonic()
    return lease if held else None
