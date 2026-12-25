#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The input policy for what the holder of a REST lease types.

The same policy judges a browser's input (``browser_handlers._handle_input``).
Without it here, whoever may take a session over could type what it forbids.
What differs is only how the caller hears of it, and that nothing further is
taken while an approval is pending: a request gets an answer, so its caller can
wait. What is not delivered yet is kept on the lease and goes with it.
"""

from __future__ import annotations

import time
import uuid
from typing import TYPE_CHECKING

from fastapi.responses import JSONResponse

from provide.telemetry import get_logger
from provide.uterm.server.bridge.hub.approvals import ApprovalRequest, ApprovalStatus
from provide.uterm.server.bridge.hub.semantics import CommandSplitter
from provide.uterm.server.bridge.routes.browser_handlers import _is_noop_policy_gate

if TYPE_CHECKING:
    from fastapi import Request

    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.bridge.hub.ext import PolicyContext
    from provide.uterm.server.bridge.models import HijackSession

logger = get_logger(__name__)


async def admit_rest_input(
    hub: TermHub, request: Request, worker_id: str, hijack_id: str, keys: str
) -> str | JSONResponse:
    """What to type for *keys* under lease *hijack_id*, or the answer if nothing is.

    With a policy, a line that is not complete is kept, since a command sent in
    pieces would escape judgement. The text returned is then the whole line.
    """
    if _is_noop_policy_gate(hub._policy_gate):
        return keys
    async with hub._lock:
        lease = _waiting_lease(hub, worker_id, hijack_id)
        if isinstance(lease, JSONResponse):
            return lease
        has_partial_line = bool(lease.input_line)
    context = await hub.prepare_policy_context(request, worker_id, action="input")  # type: ignore[arg-type]
    if not has_partial_line and not _ends_a_line(keys):
        stopped = await _judge(hub, context, hijack_id, keys, keys)
        if stopped is not None:
            return stopped

    async with hub._lock:
        lease = _waiting_lease(hub, worker_id, hijack_id)
        if isinstance(lease, JSONResponse):
            return lease
        command = lease.input_line + keys
        lease.input_line = ""
        if len(command) > hub.max_buffer_chars:
            return JSONResponse({"error": "Input too long."}, status_code=400)
        if not _ends_a_line(command):
            lease.input_line = command
            return JSONResponse({"ok": False, "status": "buffered"}, status_code=202)

    parts = CommandSplitter().split(command)
    for part in parts if len(parts) > 1 else [command]:
        stopped = await _judge(hub, context, hijack_id, part, command)
        if stopped is not None:
            return stopped
    return command


def _ends_a_line(text: str) -> bool:
    return "\r" in text or "\n" in text


def _waiting_lease(hub: TermHub, worker_id: str, hijack_id: str) -> HijackSession | JSONResponse:
    """The live lease, if it can take input. Call it under the hub lock."""
    state = hub.registry.get(worker_id)
    lease = None if state is None else state.hijack_session
    if lease is None or lease.hijack_id != hijack_id or lease.lease_expires_at <= time.monotonic():
        return JSONResponse({"error": "Invalid or expired hijack session."}, status_code=404)
    if lease.awaiting_approval is not None:
        return JSONResponse({"error": "Earlier input is waiting for approval."}, status_code=409)
    return lease


async def _judge(hub: TermHub, context: PolicyContext, hijack_id: str, part: str, command: str) -> JSONResponse | None:
    """Ask the policy about *part*; unless it allows it, refuse or hold *command*."""
    worker_id = context.worker_id
    decision = await hub._policy_gate.intercept_input(part, context)
    if decision.action == "allow":
        return None
    if decision.action != "hold":
        logger.debug("rest_input_blocked_by_policy worker_id=%s action=%s", worker_id, decision.action)
        return JSONResponse({"error": f"Command part blocked by policy: {part}"}, status_code=403)

    now = time.time()
    approval = ApprovalRequest(
        id=decision.request_id or str(uuid.uuid4()),
        worker_id=worker_id,
        submitter_id=str(context.client_id),
        command=command,
        status=ApprovalStatus.PENDING,
        created_at=now,
        expires_at=now + decision.timeout_s,
        rest_hijack_id=hijack_id,
    )
    async with hub._lock:
        lease = _waiting_lease(hub, worker_id, hijack_id)
        if isinstance(lease, JSONResponse):
            return lease
        if not hub.approval_store.add(approval):
            return JSONResponse({"error": "Approval request ID collision."}, status_code=409)
        lease.awaiting_approval = approval.id
    await hub.broadcast(
        worker_id,
        {
            "type": "approval_pending",
            "command": command,
            "request_id": approval.id,
            "expires_at": approval.expires_at,
        },
    )
    return JSONResponse(
        {
            "ok": False,
            "status": "approval_required",
            "request_id": approval.id,
            "expires_at": approval.expires_at,
        },
        status_code=202,
    )
