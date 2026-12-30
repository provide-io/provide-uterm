#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The present screen of a session for one who has just come, and for nobody else.

What the hub has stored is the last snapshot that the worker sent, and a worker
that sends its output only may not have sent one for hours. So the hub asks the
worker itself, for whoever joins and for whoever fell behind.

The answer goes to those who wait for one. Nobody else may notice, least of all the
holder of a hijack, who may be waiting for a certain screen: it is not stored, is no
event of the session, and is told by the id of its question. A worker that does not
send the id back is not refused: its answer is a snapshot like any other, for
everybody.

Many who join at once lead to one question. The worker's answer comes after the join
in its stream, so it is new enough for whoever joined while the question was out.
"""

from __future__ import annotations

import asyncio
import time
import uuid
from asyncio import sleep as _wait
from typing import TYPE_CHECKING, Any

from provide.uterm.bridge.contracts import SCREEN_QUESTION_LOST_S, SCREEN_QUESTION_PREFIX

if TYPE_CHECKING:
    from fastapi import WebSocket


def is_for_those_who_wait(req_id: Any) -> bool:
    """Whether a snapshot with this id answers a question that was asked for somebody."""
    return isinstance(req_id, str) and req_id.startswith(SCREEN_QUESTION_PREFIX)


SCREEN_WARNING = {"type": "error", "message": "The worker has not sent its current screen."}


def _question() -> dict[str, Any]:
    return {"type": "snapshot_req", "req_id": f"{SCREEN_QUESTION_PREFIX}{uuid.uuid4()}", "ts": time.time()}


async def _timeout(hub: Any, worker_id: str, worker: WebSocket) -> None:
    """One shared timeout. A late answer to either question still satisfies the group."""
    await _wait(SCREEN_QUESTION_LOST_S)
    async with hub._lock:
        st = hub.registry.get(worker_id)
        if st is None or st.worker_ws is not worker or st.screen_timeout is not asyncio.current_task():
            return
        waiting = frozenset(ws for ws in st.awaiting_screen if ws in st.browsers)
        if not waiting:
            return
        if hub.join_screen_timeout == "retry":
            st.screen_asked_at = time.monotonic()
            question = _question()
        else:
            question = None
    if question is None:
        await hub.router.broadcast(worker_id, dict(SCREEN_WARNING), only=waiting)
    else:
        await hub.send_worker(worker_id, question, expected_worker=worker)


async def request_screen_for(hub: Any, worker_id: str, ws: WebSocket) -> None:
    """Have the worker's present screen shown to *ws*, a browser of the session."""
    async with hub._lock:
        st = hub.registry.get(worker_id)
        # The agent of a tunnel has no answer to give.
        if st is None or st.worker_ws is None or st.is_tunnel_worker or ws not in st.browsers:
            return
        # Whoever left meanwhile is forgotten here, for a worker may never answer.
        st.awaiting_screen = {waiting for waiting in st.awaiting_screen if waiting in st.browsers} | {ws}
        now = time.monotonic()
        if st.screen_asked_at is not None and now - st.screen_asked_at < SCREEN_QUESTION_LOST_S:
            return
        if hub.join_screen_timeout != "keep":
            if st.screen_timeout is not None:
                st.screen_timeout.cancel()
            st.screen_timeout = asyncio.create_task(_timeout(hub, worker_id, st.worker_ws))
        st.screen_asked_at = now
    await hub.send_worker(worker_id, _question())


async def show_those_who_wait(hub: Any, worker_id: str, screen: dict[str, Any], worker: WebSocket) -> None:
    """Show *screen*, which *worker* answered with, to those who wait for one."""
    async with hub._lock:
        st = hub.registry.get(worker_id)
        if st is None or st.worker_ws is not worker:
            return
        waiting = frozenset(st.awaiting_screen)
        forget_who_waits(st)
    if waiting:
        await hub.router.broadcast(worker_id, screen, only=waiting)


def forget_who_waits(st: Any) -> None:
    """There is no question out any more. Caller must hold ``hub._lock``."""
    st.end_screen_wait()
