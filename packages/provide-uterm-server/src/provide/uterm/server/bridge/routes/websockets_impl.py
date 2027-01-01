#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""WebSocket terminal routes for the hijack hub.

Registers:
- ``/ws/worker/{worker_id}/term``  — worker → hub (terminal output, snapshots)
- ``/ws/browser/{worker_id}/term`` — browser → hub (dashboard viewer + hijack control)
"""

from __future__ import annotations

import asyncio
import time
from contextlib import suppress
from typing import TYPE_CHECKING, Annotated, Any, cast

from pydantic import ValidationError

from provide.telemetry import get_logger, get_tracer

try:
    from fastapi import APIRouter, Path, WebSocket, WebSocketDisconnect
except ImportError as _e:  # pragma: no cover
    raise ImportError("fastapi is required for hijack routes: pip install 'provide-uterm[websocket]'") from _e


from provide.uterm.bridge.contracts import (
    CURRENT_PROTOCOL_VERSION,
    MAX_PROTOCOL_VERSION,
    MIN_PROTOCOL_VERSION,
    PREFERRED_PROTOCOL_VERSION,
)
from provide.uterm.control_channel import (
    ControlFrameDecoder,
    ControlFrameProtocolError,
    DataChunk,
    encode_control_frame,
)
from provide.uterm.server.bridge.browser_outbox import BrowserOutbox, SessionPace
from provide.uterm.server.bridge.frames import (
    make_hello_frame,
    make_term_frame,
    make_worker_connected_frame,
    make_worker_disconnected_frame,
)
from provide.uterm.server.bridge.hub.approval_announcements import show_pending_approvals
from provide.uterm.server.bridge.hub.connection import (
    WorkerReplacedError,
    close_inactive,
    close_replaced,
    worker_arrivals,
)
from provide.uterm.server.bridge.identity import only_watches
from provide.uterm.server.bridge.models import VALID_ROLES
from provide.uterm.server.bridge.ratelimit import TokenBucket
from provide.uterm.server.bridge.routes.browser_handlers import handle_browser_message
from provide.uterm.server.bridge.routes.departure import see_through
from provide.uterm.server.bridge.routes.websockets_browser import (
    dispatch_browser_event,
    resume_worker_on_disconnect,
)
from provide.uterm.server.bridge.routes.websockets_worker import (
    _build_worker_frame,
    _dispatch_worker_frame,
    _handle_worker_hello,
)
from provide.uterm.server.ws_denial import refuse_handshake

if TYPE_CHECKING:
    from provide.uterm.server.bridge.hub import BrowserRoleResolutionError, TermHub
    from provide.uterm.server.runtime import HostedSessionRuntime
else:
    from provide.uterm.server.bridge.hub import BrowserRoleResolutionError

logger = get_logger(__name__)
_WORKER_HIJACK_CLEANUP_INTERVAL_S = 1.0
_BROWSER_HIJACK_CLEANUP_INTERVAL_S = 1.0


def _set_ws_span_attrs(span: Any, **attrs: str | None) -> None:
    """Set uterm.* attributes on a span if it exposes set_attribute."""
    set_attr = getattr(span, "set_attribute", None)
    if not callable(set_attr):
        return
    for key, val in attrs.items():
        if val is not None:
            set_attr(f"uterm.{key}", val)


async def _periodic_hijack_cleanup(hub: TermHub, worker_id: str, interval_s: float) -> None:
    """Run lease cleanup on a fixed cadence while a WS handler is active."""
    while True:
        await asyncio.sleep(interval_s)
        await hub.cleanup_expired_hijack(worker_id)


def _external_runtime(websocket: WebSocket, worker_id: str) -> HostedSessionRuntime | None:
    """A standalone hub may have no registry. Resolve anew after session changes."""
    app = getattr(websocket, "scope", {}).get("app")
    registry = getattr(getattr(app, "state", None), "uterm_registry", None)
    if registry is None:
        return None
    runtime: HostedSessionRuntime | None = registry.get_runtime(worker_id)
    return runtime if runtime and runtime.definition.connector_type == "external" else None


async def _ws_worker_term(hub: TermHub, websocket: WebSocket, worker_id: str) -> None:
    auth_header = websocket.headers.get("authorization", "")
    provided = auth_header.removeprefix("Bearer ").strip() if auth_header.startswith("Bearer ") else ""
    if not hub.admits_worker(provided):
        await refuse_handshake(websocket, 401, "authentication required")
        return
    arrival = next(worker_arrivals)
    await websocket.accept()
    # Register worker, atomically clearing any stale hijack state from a
    # crashed previous connection.  A crashed worker may reconnect before its
    # old finally block clears state; the identity check `worker_ws is old_ws`
    # in deregister_worker skips cleanup when a new connection has already
    # overwritten worker_ws, so stale REST clients cannot send keystrokes under
    # a dead session.
    try:
        prev_was_hijacked = await hub.register_worker(worker_id, websocket, arrival=arrival)
    except WorkerReplacedError:
        logger.info("worker_replaced_before_registration")
        await close_replaced(websocket)
        return
    cleanup_task: asyncio.Task[None] | None = None
    try:
        await hub.touch_activity(worker_id)
        with get_tracer(__name__).start_as_current_span("uterm.ws.worker.connect") as _w_span:
            _set_ws_span_attrs(_w_span, worker_id=worker_id, operation="ws.worker.connect")
        logger.info("term_worker_connected")
        if prev_was_hijacked:
            hub.notify_hijack_changed(worker_id, enabled=False, owner=None)
            await hub.broadcast_hijack_state(worker_id)
        await hub.broadcast(worker_id, cast("dict[str, Any]", make_worker_connected_frame(worker_id)))
        await hub.request_snapshot(worker_id)

        cleanup_task = asyncio.create_task(_periodic_hijack_cleanup(hub, worker_id, _WORKER_HIJACK_CLEANUP_INTERVAL_S))
        decoder = ControlFrameDecoder(max_control_payload_bytes=hub.max_ws_message_bytes)
        while True:
            try:
                raw = await asyncio.wait_for(websocket.receive_text(), timeout=hub.ws_idle_timeout_s)
            except TimeoutError:
                logger.info("ws_worker_idle_timeout")
                break
            size = len(raw.encode("utf-8"))
            if size > hub.max_ws_message_bytes:
                logger.warning("ws_worker_oversized size=%d", size)
                continue
            if not await hub.is_active_worker(worker_id, websocket):
                await close_inactive(hub, worker_id, websocket)
                logger.debug("ws_worker_closed_inactive")
                break
            try:
                events = decoder.feed(raw)
            except ControlFrameProtocolError as exc:
                logger.warning("ws_worker_bad_stream raw_len=%d", size)
                with suppress(Exception):
                    await websocket.close(code=1003, reason=str(exc))
                    logger.debug("ws_worker_closed_protocol_error")
                break
            for event in events:
                if isinstance(event, DataChunk):
                    if event.data:  # pragma: no branch
                        await hub.touch_activity(worker_id)
                        runtime = _external_runtime(websocket, worker_id)
                        if runtime is not None:
                            await runtime.record_external(websocket, {"type": "term", "data": event.data})
                        await hub.broadcast(
                            worker_id,
                            cast("dict[str, Any]", make_term_frame(event.data, ts=time.time())),
                        )
                        # Also publish to EventBus so fanout OutputCollector can
                        # accumulate output_delta from PTY-backed sessions.
                        await hub.append_event(worker_id, "term", {"data": event.data})
                    continue
                msg = event.control
                mtype = msg.get("type")
                # Not ``in {...}``: a type may be a list, which has no hash.
                if mtype not in ("worker_hello", "snapshot", "analysis", "status"):
                    logger.debug("ws_worker_ignored")
                    continue
                if mtype == "worker_hello":
                    # ``worker_hello`` carries no validated frame builder —
                    # it negotiates protocol + applies the input mode, doing
                    # its own I/O. It can end the connection (protocol mismatch)
                    # or not; handle it entirely here, OUTSIDE the
                    # builder guard below.
                    if await _handle_worker_hello(hub, websocket, worker_id, msg):
                        return
                    continue

                # Finding #5d (narrowed): validate the control-frame BUILDER
                # at the trust boundary. The builders below
                # (make_snapshot_frame / make_analysis_frame /
                # coerce_worker_status_frame) enforce field types and raise
                # on a malformed worker frame (e.g. snapshot
                # ``cursor.x="abc"``). Without this guard that exception
                # would reach the OUTER except and tear down the worker
                # session AND every browser viewing it — a DoS from one bad
                # frame. The guard isolates the bad frame: ``drop`` (default)
                # drops it and keeps the session alive; ``reject`` sends an
                # error frame and closes 1003.
                #
                # CRITICAL: the ``try`` wraps ONLY the builder call. The
                # downstream I/O (update_last_snapshot / broadcast /
                # append_event + redaction) runs OUTSIDE it, so a genuine
                # server-side failure there is NOT mis-isolated as an
                # "invalid worker frame" (mis-counted + swallowed, masking a
                # real bug) — it propagates to the outer handler. The
                # builder runs BEFORE any state mutation, so a build failure
                # also cannot leave partial state (snapshot stored but never
                # broadcast/recorded).
                #
                # The DataChunk (raw terminal data) hot path stays OUTSIDE
                # this wrapper (above) — it builds no validated frame and
                # must not pay the try/except cost.
                #
                # Only frame-MALFORMATION errors are caught.
                # ``WebSocketDisconnect`` / ``CancelledError`` are NOT
                # subclasses of the caught types, so they still propagate.
                try:
                    built_frame = _build_worker_frame(mtype, msg)
                except (ValidationError, ValueError, KeyError, TypeError):
                    # A malformed worker control frame failed type validation
                    # in a builder above. Isolate it per the configured
                    # policy so one bad frame cannot DoS the session +
                    # viewers.
                    hub.metric("ws_worker_frame_invalid_total")
                    if hub.worker_frame_on_invalid == "reject":
                        logger.warning("ws_worker_frame_invalid_reject")
                        with suppress(Exception):
                            await websocket.send_text(
                                encode_control_frame({"type": "error", "reason": "invalid_frame"})
                            )
                            await websocket.close(code=1003, reason="invalid_frame")
                        return
                    logger.debug("ws_worker_frame_invalid_drop")
                    continue

                # Builder succeeded → dispatch the I/O OUTSIDE the guard so a
                # downstream failure propagates instead of being miscounted.
                if mtype == "snapshot":
                    paint = msg.get("ansi_repaint")
                    if isinstance(paint, str) and hub._output_policy_gate is None:
                        built_frame["ansi_repaint"] = paint
                    runtime = _external_runtime(websocket, worker_id)
                    if runtime is not None:
                        await runtime.record_external(websocket, built_frame)
                await _dispatch_worker_frame(hub, worker_id, mtype, built_frame, websocket, msg.get("req_id"))
    except WebSocketDisconnect:
        # Normal worker disconnect; the finally block below performs cleanup.
        pass
    except Exception:  # pragma: no cover
        logger.warning("term_worker_ws_error")
    finally:
        await see_through(hub, _worker_left(hub, websocket, worker_id, cleanup_task))


async def _worker_left(
    hub: TermHub, websocket: WebSocket, worker_id: str, cleanup_task: asyncio.Task[None] | None
) -> None:
    """Take a worker off the hub, and have the browsers told."""
    # There is none if the worker left while the browsers were told that it came.
    if cleanup_task is not None:
        cleanup_task.cancel()
        await asyncio.wait({cleanup_task})
    should_broadcast, was_hijacked = await hub.deregister_worker(worker_id, websocket)
    with get_tracer(__name__).start_as_current_span("uterm.ws.worker.disconnect") as _wd_span:
        _set_ws_span_attrs(_wd_span, worker_id=worker_id, operation="ws.worker.disconnect")
    if should_broadcast:
        runtime = _external_runtime(websocket, worker_id)
        if runtime is not None:
            await runtime.record_external(websocket, None)
        hub.metric("ws_disconnect_total")
        hub.metric("ws_disconnect_worker_total")
        logger.info("term_worker_disconnected")
        _broadcast_task = asyncio.create_task(
            hub.broadcast(
                worker_id,
                cast("dict[str, Any]", make_worker_disconnected_frame(worker_id)),
            )
        )
        hub._background_tasks.add(_broadcast_task)
        _broadcast_task.add_done_callback(hub._background_tasks.discard)
        _broadcast_task.add_done_callback(
            lambda t: (
                logger.warning("worker_disconnected_broadcast_failed")
                if not t.cancelled() and t.exception() is not None
                else None
            )
        )
        if was_hijacked:
            hub.notify_hijack_changed(worker_id, enabled=False, owner=None)
            _hijack_state_task = asyncio.create_task(hub.broadcast_hijack_state(worker_id))
            hub._background_tasks.add(_hijack_state_task)
            _hijack_state_task.add_done_callback(hub._background_tasks.discard)
            _hijack_state_task.add_done_callback(
                lambda t: (
                    logger.warning("broadcast_hijack_state_failed")
                    if not t.cancelled() and t.exception() is not None
                    else None
                )
            )
    await hub.prune_if_idle(worker_id)


async def _ws_browser_term(hub: TermHub, websocket: WebSocket, worker_id: str) -> None:
    # Multi-backend Playwright e2e: UTERM_TEST_MODE=1 forces admin (never default-on).
    import os as _os

    if _os.environ.get("UTERM_TEST_MODE") == "1":
        role = "admin"
    else:
        try:
            role = await hub.resolve_role_for_browser(websocket, worker_id)
        except BrowserRoleResolutionError:
            # Nobody said that they may not, so it is no 403: they may ask again.
            await refuse_handshake(websocket, 503, "browser role resolution failed")
            return
        if role not in VALID_ROLES:  # pragma: no cover
            role = "viewer"
    await websocket.accept()
    can_hijack = role == "admin"
    # True once this browser has owned a dashboard hijack this session.
    # Retained even after the hijack is released so the finally block can
    # send a resume if the worker is still paused.  Does NOT reflect current
    # ownership — check hub state for that.
    owned_hijack = False
    # Declared before the try so the finally can safely guard it: the
    # cleanup task is created INSIDE the try (after the handshake), so on
    # an early disconnect/raise it may never be assigned.
    cleanup_task: asyncio.Task[None] | None = None
    # Capture all startup state atomically while registering the browser.
    # register_browser increments the per-principal browser quota; the
    # paired decrement lives in cleanup_browser_disconnect, invoked from
    # the finally below. The try MUST start immediately after this call so
    # that any setup line raising (or the browser disconnecting) between
    # the increment and the receive loop still runs the finally — otherwise
    # the quota counter leaks and the principal is eventually locked out.
    browser_state = await hub.register_browser(worker_id, websocket, role, defer_broadcast=True)
    try:
        await hub.touch_activity(worker_id)
        with get_tracer(__name__).start_as_current_span("uterm.ws.browser.connect") as _b_span:
            _set_ws_span_attrs(_b_span, worker_id=worker_id, operation="ws.browser.connect", role=role)
        is_hijacked = browser_state["is_hijacked"]
        hijacked_by_me = browser_state["hijacked_by_me"]
        worker_online = browser_state["worker_online"]
        input_mode = browser_state["input_mode"]
        initial_snapshot = browser_state["initial_snapshot"]

        _resume_token = browser_state.get("resume_token")
        _hello_kwargs: dict[str, Any] = {
            "worker_id": worker_id,
            "can_hijack": can_hijack,
            "hijacked": is_hijacked,
            "hijacked_by_me": hijacked_by_me,
            "worker_online": worker_online,
            "input_mode": input_mode,
            "role": role,
            "hijack_control": "ws",
            "hijack_step_supported": True,
            "capabilities": {
                "hijack_control": "ws",
                "hijack_step_supported": True,
            },
            "resume_supported": hub.resume_store is not None,
            "resume_token": _resume_token,
            "protocol_version": CURRENT_PROTOCOL_VERSION,
            # Range advertisement for client-side negotiation. Browsers
            # currently don't echo back, so this is informational; the
            # field exists so future browser versions can read it.
            "protocol": {
                "selected": PREFERRED_PROTOCOL_VERSION,
                "server_min": MIN_PROTOCOL_VERSION,
                "server_max": MAX_PROTOCOL_VERSION,
            },
        }
        _dm_connect: Any = None if only_watches(websocket) else getattr(hub, "deckmux_on_browser_connect", None)
        enabled = getattr(hub, "presence_enabled", None)
        if enabled and not enabled(worker_id):
            _dm_connect = None
        if _dm_connect is not None:
            _hello_kwargs["presence_enabled"] = True
        await websocket.send_text(encode_control_frame(make_hello_frame(**_hello_kwargs)))
        await websocket.send_text(encode_control_frame(await hub.hijack_state_msg_for(worker_id, websocket)))

        if _dm_connect is not None:
            # UTERM_TEST_MODE=1: use connection-scoped DeckMux identity so
            # multi-tab Playwright sees distinct users (shared test admin).
            import os as _os

            _dm_principal = None
            if _os.environ.get("UTERM_TEST_MODE") != "1":
                _dm_principal = getattr(getattr(websocket, "state", None), "uterm_principal", None)
            sync_msg = await _dm_connect(worker_id, websocket, role, principal=_dm_principal)
            if sync_msg:
                await websocket.send_text(encode_control_frame(sync_msg))

        if initial_snapshot is not None:
            # The connect-time output-policy redaction already happened in
            # register_browser (role-scoped to this websocket). initial_snapshot
            # here is already a redacted copy when a policy is active (M5).
            await websocket.send_text(encode_control_frame(initial_snapshot))
        # That one may be old, and there may be none.
        await hub.request_screen_for(worker_id, websocket)
        await hub.activate_browser_broadcasts(worker_id, websocket)
        await show_pending_approvals(hub, worker_id, websocket, role)

        cleanup_task = asyncio.create_task(_periodic_hijack_cleanup(hub, worker_id, _BROWSER_HIJACK_CLEANUP_INTERVAL_S))
        decoder = ControlFrameDecoder(max_control_payload_bytes=hub.max_ws_message_bytes)
        _browser_bucket = TokenBucket(hub.browser_rate_limit_per_sec)
        # Separate budget for non-input control frames. See
        # ``browser_control_rate_limit_per_sec`` in TermHub for the
        # threat-model rationale.
        _browser_control_bucket = TokenBucket(hub.browser_control_rate_limit_per_sec)
        while True:
            try:
                raw = await asyncio.wait_for(websocket.receive_text(), timeout=hub.ws_idle_timeout_s)
            except TimeoutError:
                logger.info("ws_browser_idle_timeout")
                break
            size = len(raw.encode("utf-8"))
            if size > hub.max_ws_message_bytes:
                logger.warning("ws_browser_oversized size=%d", size)
                continue
            try:
                events = decoder.feed(raw)
            except ControlFrameProtocolError as exc:
                logger.warning("ws_browser_bad_stream")
                with suppress(Exception):
                    await websocket.close(code=1003, reason=str(exc))
                    logger.debug("ws_browser_closed_protocol_error")
                break
            for event in events:
                # Per-frame rate-limit + resume/presence/fanout/generic
                # dispatch lives in ``dispatch_browser_event``. A ``resume``
                # frame can update the local ``role`` / ``can_hijack``, so
                # those (and ``owned_hijack``) are read back from the return.
                role, can_hijack, owned_hijack = await dispatch_browser_event(
                    hub,
                    websocket,
                    worker_id,
                    role,
                    can_hijack,
                    owned_hijack,
                    event,
                    _browser_bucket,
                    _browser_control_bucket,
                )

    except WebSocketDisconnect:
        # Normal browser disconnect; the finally block below performs cleanup.
        pass
    except Exception:  # pragma: no cover
        logger.warning("term_browser_ws_error")
    finally:
        await see_through(hub, _browser_left(hub, websocket, worker_id, owned_hijack, cleanup_task))


async def _browser_left(
    hub: TermHub, websocket: WebSocket, worker_id: str, owned_hijack: bool, cleanup_task: asyncio.Task[None] | None
) -> None:
    """Give back what a browser held, and then tell the others of the session.

    In this order: one of them may take nothing, and the worker is not to stay
    paused meanwhile.
    """
    hub.metric("ws_disconnect_total")
    hub.metric("ws_disconnect_browser_total")
    # There is none if the browser left during the handshake.
    if cleanup_task is not None:
        cleanup_task.cancel()
    await hub.touch_activity(worker_id)
    # Atomically detect ownership, capture REST-session liveness, and clear
    # the owner — all in one lock block to avoid the TOCTOU window where
    # _is_owner() returns True but another coroutine steals hijack_owner
    # (or vice-versa), and to avoid a second lock round-trip for
    # has_valid_rest_lease after the owner has already been cleared.
    held = await hub.cleanup_browser_disconnect(worker_id, websocket, owned_hijack)
    was_owner = held["was_owner"]
    resume = not held["rest_still_active"] if was_owner else held["resume_without_owner"]
    # Checked again: a concurrent hijack_acquire may have written a new session
    # since the lock was released.
    if resume and not await hub.check_still_hijacked(worker_id):
        resume_worker_on_disconnect(hub, worker_id)
        if was_owner:
            hub.notify_hijack_changed(worker_id, enabled=False, owner=None)
    if was_owner:
        await hub.append_event(worker_id, "hijack_released", {"owner": "dashboard_ws_disconnect"})
    _dm_disconnect: Any = getattr(hub, "deckmux_on_browser_disconnect", None)
    if _dm_disconnect is not None:
        await _dm_disconnect(worker_id, websocket)
    if was_owner:
        await hub.broadcast_hijack_state(worker_id)
    if cleanup_task is not None:
        await asyncio.wait({cleanup_task})
    await hub.prune_if_idle(worker_id)


async def _behind_an_outbox(hub: TermHub, websocket: WebSocket, worker_id: str) -> None:
    """Serve a browser that may read as slowly as it likes without anybody else noticing."""

    async def last_screen() -> str | None:
        screen = await hub.get_last_snapshot(worker_id, outbox.socket)
        return None if screen is None else encode_control_frame(screen)

    pace = hub.browser_paces.setdefault(worker_id, SessionPace())
    outbox = BrowserOutbox(
        websocket,
        pace,
        idle_limit_s=hub.ws_idle_timeout_s,
        last_screen=last_screen,
        ask_for_screen=lambda: hub.request_screen_for(worker_id, outbox.socket),
    )

    async def put_away() -> None:
        await outbox.stop()
        if not pace.outboxes and hub.browser_paces.get(worker_id) is pace:
            del hub.browser_paces[worker_id]

    try:
        await _ws_browser_term(hub, outbox.socket, worker_id)
    finally:
        await see_through(hub, put_away())


def register_ws_routes(hub: TermHub, router: APIRouter) -> None:
    """Attach WebSocket terminal routes to *router*."""
    hub._on_browser_message = handle_browser_message

    @router.websocket("/ws/worker/{worker_id}/term")
    async def ws_worker_term(websocket: WebSocket, worker_id: Annotated[str, Path(pattern=r"^[\w\-]+$")]) -> None:
        await _ws_worker_term(hub, websocket, worker_id)

    @router.websocket("/ws/browser/{worker_id}/term")
    async def ws_browser_term(
        websocket: WebSocket,
        worker_id: Annotated[str, Path(pattern=r"^[\w\-]+$")],
    ) -> None:
        await _behind_an_outbox(hub, websocket, worker_id)
