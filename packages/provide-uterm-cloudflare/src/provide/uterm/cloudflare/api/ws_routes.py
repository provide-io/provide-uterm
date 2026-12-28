#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Browser and worker WebSocket message dispatch for the Cloudflare backend.

The Cloudflare backend supports identity-bound browser WebSocket hijack
negotiation as well as the REST lease API.  Both paths share the Durable
Object's input-delivery guard so ownership cannot change across worker I/O.
"""

from __future__ import annotations

import time
from typing import TYPE_CHECKING, Any, cast

from provide.telemetry import get_logger
from provide.uterm.cloudflare.api._hello import hello_frame
from provide.uterm.cloudflare.auth.resume_token import is_resume_token_of, resume_token_for
from provide.uterm.cloudflare.auth.visitor import NOBODY

from provide.uterm.bridge.contracts import MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, negotiate_protocol_version

if TYPE_CHECKING:
    from provide.uterm.cloudflare.cf_types import CFWebSocket

logger = get_logger(__name__)

_OPEN = 1
_ROLE_RANK = {"viewer": 0, "operator": 1, "admin": 2}

try:
    from provide.uterm.cloudflare.contracts import MessageLimits, ProtocolError, RuntimeProtocol, parse_stream
except Exception:  # pragma: no cover
    from contracts import (  # type: ignore[import-not-found,no-redef]  # pragma: no cover  # ty:ignore[import-not-found]
        MessageLimits,
        ProtocolError,
        RuntimeProtocol,
        parse_stream,
    )


async def handle_socket_message(runtime: RuntimeProtocol, ws: CFWebSocket, raw: str, *, is_worker: bool) -> None:
    try:
        frames = parse_stream(
            raw,
            data_frame_type="term" if is_worker else "input",
            limits=MessageLimits(
                max_ws_message_bytes=runtime.config.limits.max_ws_message_bytes,
                max_input_chars=runtime.config.limits.max_input_chars,
            ),
        )
    except ProtocolError as exc:
        await runtime.send_ws(ws, {"type": "error", "message": str(exc)})
        return

    for frame in frames:
        if getattr(ws, "readyState", _OPEN) != _OPEN:
            # It was closed from here, and what else came with the message counts no more.
            return
        if is_worker:
            # Declared str | None (not the narrow wire Literal) so the browser
            # branch below can hold runtime-only control types like "ack".
            frame_type: str | None = frame.get("type")
            if frame_type == "snapshot":
                if not await runtime.take_screen(cast("dict[str, Any]", frame)):
                    continue
            elif frame_type == "worker_hello":
                mode = frame.get("mode")
                # Protocol range negotiation. Accept the new {min,max,preferred}
                # block or the legacy single int; missing fields default to v1.
                _proto_block = frame.get("protocol")
                if isinstance(_proto_block, dict):
                    _client_min = int(_proto_block.get("min", MIN_PROTOCOL_VERSION))
                    _client_max = int(_proto_block.get("max", MAX_PROTOCOL_VERSION))
                elif "protocol_version" in frame:
                    _legacy_v = int(frame.get("protocol_version") or 0)
                    _client_min = _legacy_v if _legacy_v >= 1 else 1
                    _client_max = _client_min
                else:
                    _client_min = 1
                    _client_max = 1
                _selected = negotiate_protocol_version(_client_min, _client_max)
                if _selected is None:
                    logger.warning(
                        "worker_hello_protocol_mismatch worker_id=%s client=[%d,%d] server=[%d,%d]",
                        runtime.worker_id,
                        _client_min,
                        _client_max,
                        MIN_PROTOCOL_VERSION,
                        MAX_PROTOCOL_VERSION,
                    )
                    # Close the worker WS with the same error contract as the
                    # FastAPI server. CF Workers WebSocket close API only takes
                    # code + reason — the structured frame goes through
                    # broadcast first, then we close.
                    try:
                        await runtime.broadcast_worker_frame(
                            {
                                "type": "error",
                                "reason": "protocol_mismatch",
                                "client_min": _client_min,
                                "client_max": _client_max,
                                "server_min": MIN_PROTOCOL_VERSION,
                                "server_max": MAX_PROTOCOL_VERSION,
                            }
                        )
                    except Exception:
                        # Best-effort error frame; the socket is closed immediately below regardless.
                        pass
                    try:
                        ws.close(1002, "protocol_mismatch")
                    except Exception:
                        # The socket may already be closed; the mismatch was already reported where possible.
                        pass
                    return
                if mode in {"hijack", "open"} and (mode != "open" or runtime.hijack.session is None):
                    # Block open mode while a hijack lease is active (mirrors FastAPI set_worker_hello_mode).
                    runtime.input_mode = mode
                    runtime.store.save_input_mode(runtime.worker_id, mode)
                    logger.info(
                        "worker_hello worker_id=%s mode=%s protocol_selected=%d",
                        runtime.worker_id,
                        mode,
                        _selected,
                    )
            elif frame_type == "analysis":
                formatted = str(frame.get("formatted", ""))
                if formatted:
                    runtime.last_analysis = formatted
            await runtime.broadcast_worker_frame(frame)
            continue

        # Widen to `str | None`: browser→DO control frames include runtime-only
        # types ("ack", "resume", …) that the wire schema's worker-frame Literal
        # doesn't enumerate, so the narrow inferred type makes those checks look dead.
        frame_type = cast("str | None", frame.get("type"))

        if frame_type == "resume":
            await _handle_resume(runtime, ws, cast("dict[str, Any]", frame))
            continue

        if frame_type == "input":
            async with runtime.input_delivery_guard():
                refusal = _refusal_to_drive(runtime, ws)
                if refusal is None:
                    if turns := getattr(runtime, "turns", None):
                        turns.activity(ws)
                    await runtime.push_worker_input(str(frame.get("data", "")))
            if refusal is not None:
                await runtime.send_ws(ws, {"type": "error", "message": refusal})
            continue
        if frame_type in {"hijack_request", "hijack_release", "hijack_step"}:
            await _handle_hijack_control(runtime, ws, frame_type)
        elif frame_type in {"presence_update", "queued_input", "control_request"}:
            await _handle_presence_message(runtime, ws, cast("dict[str, Any]", frame))
        elif frame_type in {"http_action", "http_intercept_toggle", "http_inspect_toggle"}:
            # An intercepted request waits for this answer: whoever gives it
            # drives the session as much as whoever types.
            async with runtime.input_delivery_guard():
                refusal = _refusal_to_drive(runtime, ws)
                if refusal is None:
                    await runtime._send_worker_frame(cast("dict[str, object]", frame))
            if refusal is not None:
                await runtime.send_ws(ws, {"type": "error", "message": refusal})
        elif frame_type == "heartbeat":
            await _keep_hijack(runtime, ws)
        elif frame_type == "snapshot_req":
            # During a hijack only for the one who drives: a screen in between
            # would answer the prompt that he waits for.
            if runtime.hijack.session is None or _drives(runtime, ws):
                await runtime.request_snapshot()
        elif frame_type == "analyze_req":
            if _drives(runtime, ws):
                await runtime.request_analysis()
        elif frame_type == "ping":
            await runtime.send_ws(
                ws,
                {
                    "type": "heartbeat",
                    "runtime_incarnation": runtime._runtime_incarnation,
                    "runtime_activation_seq": runtime._runtime_activation_seq,
                    "ts": time.time(),
                },
            )
        elif frame_type == "ack":
            # Browser reports cumulative bytes consumed → drives Tier-A backpressure.
            # _normalize_frame already coerced "bytes" to a non-negative int.
            acked = cast("dict[str, Any]", frame).get("bytes", 0)
            await runtime.note_browser_ack(runtime.ws_key(ws), acked)


def _drives(runtime: RuntimeProtocol, ws: CFWebSocket) -> bool:
    """Whether a browser holds the hijack."""
    active = runtime.hijack.session
    return active is not None and runtime.browser_hijack_owner.get(runtime.ws_key(ws)) == active.hijack_id


async def _keep_hijack(runtime: RuntimeProtocol, ws: CFWebSocket) -> None:
    """Extend the lease of the browser that drives, which says every few seconds that it is still there."""
    async with runtime.input_delivery_guard():
        if not _drives(runtime, ws):
            return
        active = runtime.hijack.session
        runtime.hijack.heartbeat(active.hijack_id, int(runtime.config.hijack_lease_s))
        runtime.persist_lease(active)
        left_s = active.lease_expires_at - time.monotonic()
    now = time.time()
    await runtime.send_ws(ws, {"type": "heartbeat_ack", "lease_expires_at": now + left_s, "ts": now})
    await runtime.broadcast_hijack_state()


def _refusal_to_drive(runtime: RuntimeProtocol, ws: CFWebSocket) -> str | None:
    """Why a browser may not have the worker do something just now, or ``None`` if it may.

    In open mode an operator may. In hijack mode it takes the hijack.
    """
    if runtime.input_mode == "open":
        return None if runtime._socket_browser_role(ws) in {"operator", "admin"} else "viewer_cannot_send"
    if runtime.hijack.session is None:
        return "not_hijacked"
    return None if _drives(runtime, ws) else "not_owner"


def _browser_owner_identity(runtime: RuntimeProtocol, ws: CFWebSocket) -> str:
    """Return the server-issued identity for a browser ownership lease."""
    ws_id = runtime.ws_key(ws)
    token = runtime.browser_resume_tokens.get(ws_id)
    return f"browser:{token or ws_id}"


async def _handle_hijack_control(runtime: RuntimeProtocol, ws: CFWebSocket, frame_type: str) -> None:
    """Execute browser hijack control without holding the guard on errors."""
    refusal: str | None = None
    changed = False
    async with runtime.input_delivery_guard():
        ws_id = runtime.ws_key(ws)
        active = runtime.hijack.session
        if frame_type == "hijack_request":
            if runtime._socket_browser_role(ws) != "admin":
                refusal = "hijack_requires_admin"
            elif runtime.input_mode == "open":
                refusal = "hijack_unavailable_in_open_mode"
            elif runtime.worker_ws is None and getattr(runtime, "_ushell", None) is None:
                refusal = "no_worker"
            else:
                result = runtime.hijack.acquire(
                    _browser_owner_identity(runtime, ws),
                    int(getattr(runtime.config, "hijack_lease_s", 60)),
                )
                if not result.ok or result.session is None:
                    refusal = result.error or "already_hijacked"
                else:
                    runtime.browser_hijack_owner[ws_id] = result.session.hijack_id
                    runtime._set_browser_ownership_attachment(ws, result.session.hijack_id)
                    runtime.persist_lease(result.session)
                    if not result.is_renewal and not await runtime.push_worker_control(
                        "pause",
                        owner=result.session.owner,
                        lease_s=int(getattr(runtime.config, "hijack_lease_s", 60)),
                    ):
                        runtime.hijack.release(result.session.hijack_id)
                        runtime.browser_hijack_owner.pop(ws_id, None)
                        runtime._set_browser_ownership_attachment(ws, None)
                        runtime.clear_lease()
                        refusal = "no_worker"
                    else:
                        changed = True
        elif active is None or runtime.browser_hijack_owner.get(ws_id) != active.hijack_id:
            refusal = "not_owner"
        elif frame_type == "hijack_step":
            # pragma: no branch — the false arm leaves the `async with
            # input_delivery_guard()` opened above, and coverage.py records that
            # __aexit__ arc as partial only on 3.11; the identical test selection
            # reports it covered on 3.12/3.13/3.14. Same quirk already pragma'd
            # in do/session_runtime/io.py and the server's router_broadcast.py.
            if not await runtime.push_worker_control("step", owner=active.owner, lease_s=0):  # pragma: no branch
                refusal = "no_worker"
        else:
            result = runtime.hijack.release(active.hijack_id)
            if not result.ok:
                refusal = result.error or "not_owner"
            else:
                runtime.browser_hijack_owner.pop(ws_id, None)
                runtime._set_browser_ownership_attachment(ws, None)
                runtime.clear_lease()
                if not await runtime.push_worker_control("resume", owner=active.owner, lease_s=0):
                    refusal = "no_worker"
                changed = True

    if refusal is not None:
        await runtime.send_ws(ws, {"type": "error", "message": refusal})
    if changed:
        await runtime.broadcast_hijack_state()


async def _handle_presence_message(runtime: RuntimeProtocol, ws: CFWebSocket, frame: dict[str, Any]) -> None:
    """Relay a DeckMux presence message to all other connected browsers.

    The DO acts as a message router only — browser-side coordinators own state.
    Presence messages are silently dropped when the session has not been
    configured with ``presence: true`` in its KV metadata, and those of whoever
    only watches a session of another tenant always are. After a sleep nobody
    but the registry knows whether it was.
    """
    await runtime._ensure_entry()
    if not runtime._meets_people(ws):
        return
    frame_type = frame.get("type")
    sender_key = runtime.ws_key(ws)

    turns = getattr(runtime, "turns", None)
    if frame_type == "queued_input" or (frame_type == "control_request" and runtime.hijack.session is None and turns):
        if turns:
            await turns.handle(ws, frame)
        return
    if turns and frame.get("typing") is True:
        turns.activity(ws)
    # Preserve requests to the real lease holder. Never send somebody's keys along.
    if frame_type == "control_request":
        owner_key = None
        active = runtime.hijack.session
        if active is not None:
            for ws_id, candidate in list(runtime.browser_sockets.items()):  # type: ignore[attr-defined]  # ty:ignore[missing-union-attribute]
                if runtime.browser_hijack_owner.get(ws_id) == active.hijack_id:
                    owner_key = ws_id
                    target_ws = candidate
                    break
        if owner_key is not None and owner_key != sender_key:
            try:
                await runtime.send_ws(target_ws, {"type": "control_request"})
            except Exception:
                await runtime.remove_browser_socket(target_ws)
        return

    # A browser cannot impersonate another participant or supply a queue here.
    frame = {k: v for k, v in frame.items() if k not in {"keys", "queued_keys", "is_owner"}}
    frame["user_id"] = sender_key
    all_ws = runtime._all_live_sockets()  # type: ignore[attr-defined]  # ty:ignore[missing-union-attribute]
    for other_ws in all_ws:
        if runtime._socket_role(other_ws) != "browser":  # type: ignore[attr-defined]  # ty:ignore[missing-union-attribute]
            continue
        if runtime.ws_key(other_ws) == sender_key or not runtime._meets_people(other_ws):
            continue
        try:
            await runtime.send_ws(other_ws, frame)
        except Exception:
            await runtime.remove_browser_socket(other_ws)


async def _handle_resume(runtime: RuntimeProtocol, ws: CFWebSocket, frame: dict[str, Any]) -> None:
    """Handle a browser resume request using a previously issued token."""
    if not bool(getattr(runtime.config, "resume_enabled", True)):
        return
    old_token = str(frame.get("token", ""))
    if not old_token:
        return
    reclaimed_hijack = False
    rejected_stale_owner = False
    was_hijack_owner = False
    new_token = ""
    reclaimed_session: Any | None = None
    async with runtime.input_delivery_guard():
        record = runtime.store.get_resume_token(old_token)
        if record is None or record.get("worker_id") != runtime.worker_id:
            return
        visitor = runtime._visitor_on(ws) or NOBODY
        if not is_resume_token_of(old_token, visitor):
            # Whoever else shows it has seen it: from then on it is good for nobody.
            runtime.store.revoke_resume_token(old_token)
            return

        stored_role = str(record.get("role", "viewer"))
        current_role = runtime._socket_browser_role(ws)
        effective_role = stored_role
        if _ROLE_RANK.get(stored_role, 0) > _ROLE_RANK.get(current_role, 0):
            effective_role = current_role
        active = runtime.hijack.session
        was_hijack_owner = bool(record.get("was_hijack_owner")) or (
            active is not None and active.owner == f"browser:{old_token}"
        )

        if was_hijack_owner and effective_role == "admin" and runtime.input_mode != "open":
            lease_s = int(getattr(runtime.config, "hijack_lease_s", 60))
            result = runtime.hijack.acquire(f"browser:{old_token}", lease_s)
            if result.ok and result.session is not None:
                ws_key = runtime.ws_key(ws)
                runtime.browser_hijack_owner[ws_key] = result.session.hijack_id
                runtime.persist_lease(result.session)
                if not result.is_renewal:
                    pause_succeeded = await runtime.push_worker_control(
                        "pause",
                        owner=result.session.owner,
                        lease_s=lease_s,
                    )
                    live_after_pause = runtime.hijack.session
                    if not pause_succeeded or live_after_pause is not result.session:
                        runtime.hijack.release(result.session.hijack_id)
                        runtime.browser_hijack_owner.pop(ws_key, None)
                        runtime._set_browser_ownership_attachment(ws, None)
                        runtime.clear_lease()
                        # A successful pause may outlive a short lease. Restore
                        # worker input before rejecting the stale resume.
                        if pause_succeeded:
                            await runtime.push_worker_control(
                                "resume",
                                owner="browser_resume_expired",
                                lease_s=0,
                            )
                        rejected_stale_owner = True
                    else:
                        reclaimed_hijack = True
                        reclaimed_session = live_after_pause
                else:
                    reclaimed_hijack = True
                    reclaimed_session = result.session
            else:
                rejected_stale_owner = True

        if rejected_stale_owner:
            # The token is good for another try.
            return

        runtime.store.revoke_resume_token(old_token)
        new_token = resume_token_for(visitor)
        resume_ttl_s = float(getattr(runtime.config, "resume_ttl_s", 300))
        runtime.store.create_resume_token(new_token, runtime.worker_id, effective_role, resume_ttl_s)
        runtime.browser_resume_tokens[runtime.ws_key(ws)] = new_token
        if reclaimed_hijack:
            # Reclaimed ownership is advertised only from the post-I/O live
            # session witness, never from the pre-await acquire result.
            active = cast("Any", reclaimed_session)
            active.owner = f"browser:{new_token}"
            runtime.persist_lease(active)
            runtime._set_browser_ownership_attachment(
                ws,
                active.hijack_id,
                resume_token=new_token,
                browser_role=effective_role,
            )
        else:
            runtime._set_browser_ownership_attachment(
                ws,
                None,
                resume_token=new_token,
                browser_role=effective_role,
            )

    if reclaimed_hijack:
        await runtime.broadcast_hijack_state()

    # Send updated hello with resumed=True
    await runtime.send_ws(
        ws, hello_frame(runtime, effective_role, new_token, presence=runtime._meets_people(ws), resumed=True)
    )
    await runtime.send_hijack_state(ws)
    logger.info(
        "ws_browser_resumed worker_id=%s role=%s hijack_owner=%s reclaimed=%s",
        runtime.worker_id,
        effective_role,
        was_hijack_owner,
        reclaimed_hijack,
    )
