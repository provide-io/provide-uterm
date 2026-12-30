#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Orchestration-method bodies extracted from :class:`TermHub`.

These functions hold the larger orchestration bodies that used to live
inline on :class:`TermHub` — approval resolution, telemetry emission,
router construction and the worker-hello-mode wrapper. Each
:class:`TermHub` method keeps a thin one-line wrapper (preserving the
no-mixin ``hub.<name>(...)`` call surface) that forwards here with
``hub`` as the first argument. Calls back into the hub go through
``hub.<method>`` so existing tests that monkey-patch those names still
intercept.
"""

from __future__ import annotations

import asyncio
import time
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.control_channel import encode_terminal_data
from provide.uterm.server.bridge.hub.approval_announcements import announce_fanout_outcome
from provide.uterm.server.bridge.hub.core_helpers import _encode_browser_frame
from provide.uterm.server.bridge.hub.ext import TelemetryEvent, without_secrets
from provide.uterm.server.bridge.identity import only_watches

if TYPE_CHECKING:
    from fastapi import APIRouter, WebSocket

    from provide.uterm.server.bridge.hub.core_impl import TermHub
    from provide.uterm.server.bridge.hub.ext import PolicyDecision

logger = get_logger(__name__)


def create_router(hub: TermHub, *, extra_route_registrars: list[Any] | None = None) -> APIRouter:
    """Create and return a FastAPI ``APIRouter`` with all terminal routes registered."""
    from fastapi import APIRouter

    from provide.uterm.server.bridge.routes.rest import register_rest_routes
    from provide.uterm.server.bridge.routes.websockets import register_ws_routes

    router = APIRouter()
    register_rest_routes(hub, router)
    register_ws_routes(hub, router)
    for registrar in extra_route_registrars or []:
        registrar(hub, router)
    return router


async def set_worker_hello_mode(hub: TermHub, worker_id: str, mode: str) -> bool:
    """Backward-compatible wrapper for worker hello mode handling."""
    # Narrow the str arg to InputMode at the wrapper boundary; reject
    # unknown values so the cast on the next line is sound.
    if mode not in ("hijack", "open"):
        raise ValueError(f"invalid input mode: {mode!r}")
    return await hub.set_worker_hello(worker_id, mode)  # type: ignore[arg-type]


async def emit_telemetry(
    hub: TermHub,
    event_type: str,
    *,
    worker_id: str,
    principal: str | None = None,
    role: str | None = None,
    metadata: dict[str, Any] | None = None,
) -> None:
    """Emit a lifecycle telemetry event to the configured sink.

    Strictly additive and fail-open: if no sink is configured or the
    sink raises, this method silently returns. It must never alter
    control flow, block terminal I/O, or propagate exceptions.
    """
    if hub._telemetry_sink is None:
        return
    evt = TelemetryEvent(
        event_type=event_type,
        worker_id=worker_id,
        principal=principal,
        role=role,
        metadata=metadata or {},
        timestamp=time.time(),
    )
    try:
        await hub._telemetry_sink.emit(evt)
    except Exception:
        # Defensive: WebhookTelemetrySink is already fail-open, but any
        # other sink implementation might raise; absorb it here so
        # emit_telemetry is unconditionally safe to call from lifecycle hooks.
        pass


def _outcome(decision: PolicyDecision, delivered: bool) -> str:
    """What the ``approval_resolved`` of a decided command calls it."""
    if decision.action != "allow":
        return "rejected"
    return "approved" if delivered else "refused"


async def _resolve_fanout(hub: TermHub, req: Any, decision: PolicyDecision) -> tuple[bool, str | None, list[str]]:
    """Release a held fan-out, or forget it; also returns the sessions that failed."""
    fo_ctrl = getattr(hub, "fan_out_controller", None)
    if decision.action != "allow":
        logger.info("fanout_approval_rejected")
        if fo_ctrl:
            await asyncio.to_thread(fo_ctrl._on_approval_expired, req)
        return True, None, []
    if fo_ctrl is None:
        return False, "fanout_controller_unavailable", []
    result = await fo_ctrl.release_approved_command(req.id, expected_revision=req.revision)
    if result is None:
        return False, "fanout_approval_not_pending", []
    if result.error:
        return False, f"fanout_error:{result.error}", []
    if result.failed_sessions:
        if any(item.ok for item in result.results):
            return True, "fanout_partial_failure", result.failed_sessions
        return False, "fanout_delivery_failed", result.failed_sessions
    if not any(item.ok for item in result.results):
        return False, "fanout_no_targets", []
    return True, None, []


async def resolve_approval(
    hub: TermHub,
    worker_id: str,
    request_id: str,
    decision: PolicyDecision,
    command: str,
    *,
    approval_request: Any | None = None,
) -> tuple[bool, str | None]:
    """Resolve a pending approval and resume the worker if approved."""
    req = approval_request if approval_request is not None else hub.approval_store.get(request_id)
    if req is None:
        return False, "approval_not_found"
    if req.id != request_id or req.worker_id != worker_id:
        return False, "approval_mismatch"

    # The immutable store/claim snapshot is authoritative.  Never inject a
    # caller-supplied command that differs from the request that was approved.
    command = req.command
    if getattr(req, "is_fanout", False):
        delivered, detail, failed = await _resolve_fanout(hub, req, decision)
        # The other sessions of the group are not the business of whoever reads
        # the events of one; the admin who decided is told which of them failed.
        await announce_fanout_outcome(hub, req, _outcome(decision, delivered), detail)
        return delivered, f"{detail}:{','.join(failed)}" if failed else detail

    st = await hub._get(worker_id)

    # Browsers can disconnect at any await point here. A bare send that raises
    # would abort the whole resolution, leaving other browsers without their
    # approval_resolved frame and stranding them in _paused_browsers. Collect
    # dead sockets and prune them once at the end, mirroring broadcast().
    dead: set[WebSocket] = set()

    delivered = True
    refusal_reason: str | None = None
    replay_pending = False
    if decision.action == "allow":
        origin_browser = getattr(req, "origin_browser", None)
        ownership_generation = getattr(req, "ownership_generation", None)
        rest_hijack_id = getattr(req, "rest_hijack_id", None)
        if rest_hijack_id is not None:
            try:
                delivered, refusal_reason = await hub.send_owned_worker(
                    worker_id,
                    {"type": "input", "data": command, "ts": time.time()},
                    rest_hijack_id=rest_hijack_id,
                )
            finally:
                await _release_rest_input(hub, req)
        elif origin_browser is None or ownership_generation is None:
            delivered, refusal_reason = False, "invalid_owner"
        else:
            from provide.uterm.server.bridge.routes.browser_handlers import _handle_input

            async def deliver_and_replay(send_reserved: Any) -> tuple[bool, str | None]:
                command_sent = await send_reserved({"type": "input", "data": command, "ts": time.time()})
                if not command_sent:
                    return False, "no_worker"

                replay_result: str | None = None
                while buffered_data := hub._hold_buffers.pop(origin_browser, None):
                    outcome = await _handle_input(
                        hub,
                        origin_browser,
                        worker_id,
                        {"type": "input", "data": buffered_data},
                        bypass_pause=True,
                        ownership_generation_override=ownership_generation,
                        reserved_sender=send_reserved,
                    )
                    if outcome == "held":
                        return True, "replay_pending"
                    if outcome in {"blocked", "collision"}:
                        replay_result = "replay_blocked"
                    elif outcome == "send_failed":
                        return True, "replay_failed"
                return True, replay_result

            operation_result, owner_error = await hub.run_owned_browser_operation(
                worker_id,
                deliver_and_replay,
                browser_ws=origin_browser,
                ownership_generation=ownership_generation,
                source=origin_browser,
            )
            if operation_result is None:
                delivered, refusal_reason = False, owner_error
            else:
                delivered, refusal_reason = operation_result
                replay_pending = refusal_reason == "replay_pending"
    elif decision.action == "deny":
        await _release_rest_input(hub, req)
        msg = f"\r\x1b[31m[REJECTED] Command '{without_secrets(command.strip())}' blocked by Admin.\x1b[0m"
        if decision.reason:
            msg += f" \x1b[33mReason: {decision.reason}\x1b[0m"
        msg += "\r"
        for ws in list(st.browsers.keys()):
            if only_watches(ws):
                continue
            try:
                await ws.send_text(encode_terminal_data(msg))
            except Exception as exc:
                logger.debug("approval_deny_send_failed worker_id=%s: %s", worker_id, type(exc).__name__)
                dead.add(ws)

    outcome = _outcome(decision, delivered)
    for ws in list(st.browsers.keys()):
        is_origin = ws is req.origin_browser or (req.origin_browser is None and req.rest_hijack_id is None)
        if ws in hub._paused_browsers and is_origin:
            if not replay_pending:
                hub._paused_browsers.discard(ws)
            if decision.action != "allow" or not delivered:
                hub._hold_buffers.pop(ws, None)

        if only_watches(ws):
            continue
        try:
            await ws.send_text(
                _encode_browser_frame(
                    {
                        "type": "approval_resolved",
                        "outcome": outcome,
                        "request_id": request_id,
                        "detail": refusal_reason,
                    }
                )
            )
        except Exception as exc:
            logger.debug("approval_resolved_send_failed worker_id=%s: %s", worker_id, type(exc).__name__)
            dead.add(ws)

    if dead:
        await hub.remove_dead_browsers(worker_id, dead)
    await hub.append_event(
        worker_id,
        "approval_resolved",
        {
            "request_id": request_id,
            "outcome": outcome,
            "detail": refusal_reason,
        },
    )
    return delivered, refusal_reason


async def _release_rest_input(hub: TermHub, request: Any) -> None:
    """Let the REST lease that waits for *request*, if one does, type again."""
    async with hub._lock:
        state = hub.registry.get(request.worker_id)
        lease = None if state is None else state.hijack_session
        if lease is None or lease.awaiting_approval != request.id:
            return
        lease.awaiting_approval = None


async def handle_expired_approval(hub: TermHub, request: Any) -> None:
    """Settle browser state and publish the terminal outcome for one timeout."""
    current = hub.approval_store.get(request.id)
    if current is None or current.revision != request.revision or current.status.value != "timeout":
        return

    if request.is_fanout:
        await announce_fanout_outcome(hub, request, "timeout", "expired")
        return

    origin_browser = getattr(request, "origin_browser", None)
    if origin_browser is not None:
        # Settle local input state before the first await, so a timeout callback
        # cannot unpark a later approval while browser tasks are scheduled.
        hub._paused_browsers.discard(origin_browser)
        hub._hold_buffers.pop(origin_browser, None)

    await _release_rest_input(hub, request)
    async with hub._lock:
        state = hub.registry.get(request.worker_id)
        browsers = [] if state is None else [ws for ws in state.browsers if not only_watches(ws)]

    dead: set[WebSocket] = set()
    frame = _encode_browser_frame(
        {
            "type": "approval_resolved",
            "outcome": "timeout",
            "request_id": request.id,
            "detail": "expired",
        }
    )
    for ws in browsers:
        try:
            await ws.send_text(frame)
        except Exception as exc:
            logger.debug("approval_timeout_send_failed worker_id=%s: %s", request.worker_id, type(exc).__name__)
            dead.add(ws)
    if dead:
        await hub.remove_dead_browsers(request.worker_id, dead)
    await hub.append_event(
        request.worker_id,
        "approval_resolved",
        {"request_id": request.id, "outcome": "timeout", "detail": "expired"},
    )


__all__ = [
    "create_router",
    "emit_telemetry",
    "handle_expired_approval",
    "resolve_approval",
    "set_worker_hello_mode",
]
