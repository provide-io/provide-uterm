#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tell those who can decide about a held command that it waits.

They read all of it. Whoever else is shown a held command reads it without its
secrets: it was typed at somebody else's keyboard, and no terminal showed it.

A held fan-out belongs to a group, which has neither browsers nor events of its
own. It is announced in the sessions it would type in: in their events, and to
those connected to them who can decide about it. Nobody else there waits for it.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.server.bridge.hub.approvals import ApprovalStatus
from provide.uterm.server.bridge.hub.core_helpers import _encode_browser_frame
from provide.uterm.server.bridge.hub.ext import without_secrets
from provide.uterm.server.bridge.identity import only_watches

if TYPE_CHECKING:
    from fastapi import WebSocket

    from provide.uterm.server.bridge.hub.approvals import ApprovalRequest
    from provide.uterm.server.bridge.hub.core_impl import TermHub

logger = get_logger(__name__)


def _pending_frame(request: ApprovalRequest, command: str) -> str:
    return _encode_browser_frame(
        {
            "type": "approval_pending",
            "command": command,
            "request_id": request.id,
            "expires_at": request.expires_at,
        }
    )


async def is_for_admin(state: Any, principal: Any, request: ApprovalRequest) -> bool:
    """Whether the command waits for *principal*, who is an admin: the sessions it is for are of their tenant.

    A session that is gone counts for nothing, and when none is left only an
    admin of the whole server decides. *state* is the application's.
    """
    belonging: list[bool] = []
    for session_id in request.worker_ids if request.is_fanout else (request.worker_id,):
        session = await state.uterm_registry.get_definition(session_id)
        if session is not None:
            belonging.append(await state.uterm_authz.belongs(principal, session))
    return all(belonging) if belonging else principal.tenant_id is None


async def _can_decide(ws: WebSocket, role: str, request: ApprovalRequest) -> bool:
    """Whether the approval routes would let the principal of *ws* decide.

    An admin of the one session, by a share link say, is not one of them.
    """
    principal = getattr(getattr(ws, "state", None), "uterm_principal", None)
    state = getattr(getattr(ws, "app", None), "state", None)
    authz = getattr(state, "uterm_authz", None)
    if role != "admin" or principal is None or authz is None:
        return False
    try:
        return bool(await authz.is_admin(principal) and await is_for_admin(state, principal, request))
    except Exception as exc:
        logger.warning("approval_admin_check_failed: %s", type(exc).__name__)
        return False


async def _send(
    hub: TermHub, worker_id: str, request: ApprovalRequest, *, deciders: str, others: str | None = None
) -> None:
    """Send the browsers of *worker_id* one of two frames, by whether they can decide about *request*."""
    async with hub._lock:
        state = hub.registry.get(worker_id)
        browsers = [] if state is None else list(state.browsers.items())
    dead: set[WebSocket] = set()
    for ws, role in browsers:
        frame = deciders if await _can_decide(ws, role, request) else others
        if frame is None or only_watches(ws):
            continue
        try:
            await ws.send_text(frame)
        except Exception as exc:
            logger.debug("approval_announcement_failed worker_id=%s: %s", worker_id, type(exc).__name__)
            dead.add(ws)
    if dead:
        await hub.remove_dead_browsers(worker_id, dead)


async def announce_hold(hub: TermHub, request: ApprovalRequest) -> None:
    """Tell everybody in the session of *request* that it waits."""
    await _send(
        hub,
        request.worker_id,
        request,
        deciders=_pending_frame(request, request.command),
        others=_pending_frame(request, without_secrets(request.command)),
    )


async def announce_fanout_hold(hub: TermHub, request: ApprovalRequest) -> None:
    """Tell those who can decide, in each session of *request*, that it waits."""
    for worker_id in request.worker_ids:
        await _send(hub, worker_id, request, deciders=_pending_frame(request, request.command))


async def announce_fanout_outcome(hub: TermHub, request: ApprovalRequest, outcome: str, detail: str | None) -> None:
    """Tell each session of *request* what became of it."""
    result: dict[str, Any] = {"request_id": request.id, "outcome": outcome, "detail": detail}
    for worker_id in request.worker_ids:
        await _send(hub, worker_id, request, deciders=_encode_browser_frame({"type": "approval_resolved", **result}))
        await hub.append_event(worker_id, "approval_resolved", dict(result))


async def show_pending_approvals(hub: TermHub, worker_id: str, ws: WebSocket, role: str) -> None:
    """Show *ws*, which just connected to *worker_id*, what waits there if it can decide."""
    waiting = [
        request for request in hub.approval_store.pending() if worker_id in (request.worker_id, *request.worker_ids)
    ]
    for listed in waiting:
        if not await _can_decide(ws, role, listed):
            continue
        # It may have been decided while the one before it was sent, and the
        # admin was told so then.
        request = hub.approval_store.get(listed.id)
        if request is not None and request.status == ApprovalStatus.PENDING:
            await ws.send_text(_pending_frame(request, request.command))
