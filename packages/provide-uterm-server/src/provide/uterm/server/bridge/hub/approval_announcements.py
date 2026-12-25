#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tell those who can decide about a held command that it waits.

A held fan-out belongs to a group, which has neither browsers nor events of its
own. It is announced in the sessions it would type in: in their events, and to
the admins connected to them. Nobody else there waits for it, so nobody else is
shown it.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.server.bridge.hub.approvals import ApprovalStatus
from provide.uterm.server.bridge.hub.core_helpers import _encode_browser_frame

if TYPE_CHECKING:
    from fastapi import WebSocket

    from provide.uterm.server.bridge.hub.approvals import ApprovalRequest
    from provide.uterm.server.bridge.hub.core_impl import TermHub

logger = get_logger(__name__)


def _pending_frame(request: ApprovalRequest) -> str:
    return _encode_browser_frame(
        {
            "type": "approval_pending",
            "command": request.command,
            "request_id": request.id,
            "expires_at": request.expires_at,
        }
    )


async def _send_to_admins(hub: TermHub, worker_id: str, frame: str) -> None:
    async with hub._lock:
        state = hub.registry.get(worker_id)
        admins = [] if state is None else [ws for ws, role in state.browsers.items() if role == "admin"]
    dead: set[WebSocket] = set()
    for ws in admins:
        try:
            await ws.send_text(frame)
        except Exception as exc:
            logger.debug("approval_announcement_failed worker_id=%s: %s", worker_id, exc)
            dead.add(ws)
    if dead:
        await hub.remove_dead_browsers(worker_id, dead)


async def announce_fanout_hold(hub: TermHub, request: ApprovalRequest) -> None:
    """Show the admins in each session of *request* that it waits for one of them."""
    for worker_id in request.worker_ids:
        await _send_to_admins(hub, worker_id, _pending_frame(request))


async def announce_fanout_outcome(hub: TermHub, request: ApprovalRequest, outcome: str, detail: str | None) -> None:
    """Tell each session of *request* what became of it."""
    result: dict[str, Any] = {"request_id": request.id, "outcome": outcome, "detail": detail}
    for worker_id in request.worker_ids:
        await _send_to_admins(hub, worker_id, _encode_browser_frame({"type": "approval_resolved", **result}))
        await hub.append_event(worker_id, "approval_resolved", dict(result))


async def show_pending_approvals(hub: TermHub, worker_id: str, ws: WebSocket) -> None:
    """Show *ws*, an admin that just connected to *worker_id*, what waits there."""
    for listed in hub.approval_store.pending():
        if worker_id != listed.worker_id and worker_id not in listed.worker_ids:
            continue
        # It may have been decided while the one before it was sent, and the
        # admin was told so then.
        request = hub.approval_store.get(listed.id)
        if request is not None and request.status == ApprovalStatus.PENDING:
            await ws.send_text(_pending_frame(request))
