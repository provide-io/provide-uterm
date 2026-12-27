#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""FastAPI tunnel routes — binary-framed WebSocket endpoint.

Registers ``/tunnel/{worker_id}`` which accepts the binary tunnel protocol
and bridges it to TermHub (the same hub used by the legacy text protocol).
"""

from __future__ import annotations

import asyncio
import codecs
import time
from typing import TYPE_CHECKING, Annotated, Any, cast

from provide.telemetry import get_logger

try:
    from fastapi import APIRouter, Path, WebSocket, WebSocketDisconnect
except ImportError as _e:  # pragma: no cover
    raise ImportError("fastapi is required: pip install 'provide-uterm[websocket]'") from _e

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame
from provide.uterm.json_nesting import loads
from provide.uterm.server.bridge.frames import (
    make_term_frame,
    make_worker_connected_frame,
    make_worker_disconnected_frame,
)
from provide.uterm.server.bridge.hub.connection import (
    WorkerReplacedError,
    close_inactive,
    close_replaced,
    worker_arrivals,
)
from provide.uterm.server.bridge.routes.departure import see_through
from provide.uterm.server.bridge.routes.websockets_worker import _build_worker_frame
from provide.uterm.server.withdrawal import VISIT
from provide.uterm.server.withdrawal_judge import AGENT_TOKEN, good_until
from provide.uterm.server.ws_denial import refuse_handshake
from provide.uterm.tunnel.protocol import (
    CHANNEL_DATA,
    CHANNEL_HTTP,
    decode_control,
    decode_frame,
)

if TYPE_CHECKING:
    from provide.uterm.server.bridge.hub import TermHub

logger = get_logger(__name__)
_new_decoder = codecs.getincrementaldecoder("utf-8")
_HIJACK_CLEANUP_INTERVAL_S = 1.0
SHARE_SCREEN_CHARS = 32_768


async def _periodic_hijack_cleanup(hub: TermHub, worker_id: str) -> None:  # pragma: no cover — cancelled on disconnect
    """Run lease cleanup on a fixed cadence while a WS handler is active."""
    while True:
        await asyncio.sleep(_HIJACK_CLEANUP_INTERVAL_S)
        await hub.cleanup_expired_hijack(worker_id)


def register_tunnel_routes(hub: TermHub, router: APIRouter) -> None:
    """Attach the ``/tunnel/{worker_id}`` WebSocket route to *router*."""

    @router.websocket("/tunnel/{worker_id}")
    async def ws_tunnel(
        websocket: WebSocket,
        worker_id: Annotated[str, Path(pattern=r"^[\w\-]+$")],
    ) -> None:
        # Auth: accept worker_bearer_token OR per-session tunnel tokens.
        # Per-session tokens are stored as BLAKE2b hashes; verify_token
        # compares the caller-supplied plain against the stored hash in
        # constant time. See ``tunnel/token_hash.py`` for the rationale.
        auth_header = websocket.headers.get("authorization", "")
        provided = auth_header.removeprefix("Bearer ").strip() if auth_header.startswith("Bearer ") else ""
        app = cast("Any", websocket.scope.get("app"))
        tunnel_tokens = cast(
            "dict[str, dict[str, object]]", getattr(getattr(app, "state", object()), "uterm_tunnel_tokens", {})
        )
        tokens = tunnel_tokens.get(worker_id, {})
        runs_all = hub.is_worker_token(provided)
        if runs_all or not tokens.get("worker_token_hash"):
            valid = runs_all or hub.admits_worker(provided)
            _none_of_the_tunnels_right(websocket)
        else:
            valid = _is_the_tunnels_agent(websocket, provided, tokens)
            if valid:
                setattr(websocket.state, AGENT_TOKEN, provided)
        if not valid:
            await refuse_handshake(websocket, 401, "authentication required")
            return

        arrival = next(worker_arrivals)
        await websocket.accept()
        # Register the socket and its codec atomically so input cannot observe
        # a tunnel worker through the regular JSON-worker send path.
        try:
            prev_was_hijacked = await hub.register_worker(worker_id, websocket, is_tunnel_worker=True, arrival=arrival)
        except WorkerReplacedError:
            logger.info("worker_replaced_before_registration")
            await close_replaced(websocket)
            return
        registry = getattr(getattr(app, "state", object()), "uterm_registry", None)
        output = _TerminalText()
        terminal = tokens.get("tunnel_type", "terminal") == "terminal"
        cleanup_task: asyncio.Task[None] | None = None
        try:
            await hub.touch_activity(worker_id)
            if registry is not None:
                await registry.set_tunnel_connected(worker_id, True)
            logger.info("tunnel_worker_connected worker_id=%s", worker_id)
            if prev_was_hijacked:
                hub.notify_hijack_changed(worker_id, enabled=False, owner=None)
                await hub.broadcast_hijack_state(worker_id)
            await hub.broadcast(worker_id, cast("dict[str, Any]", make_worker_connected_frame(worker_id)))

            cleanup_task = asyncio.create_task(_periodic_hijack_cleanup(hub, worker_id))
            while True:
                raw = await websocket.receive_bytes()
                if len(raw) > hub.max_ws_message_bytes:
                    logger.warning("ws_tunnel_oversized size=%d", len(raw))
                    continue
                if len(raw) < 2:
                    continue
                if not await hub.is_active_worker(worker_id, websocket):
                    await close_inactive(hub, worker_id, websocket)
                    break

                frame = decode_frame(raw)

                shared_by = websocket if terminal and frame.channel == CHANNEL_DATA else None
                if frame.is_control:
                    await _handle_control(hub, websocket, worker_id, frame.payload)
                elif frame.is_eof:
                    logger.info("tunnel_eof worker_id=%s channel=%d", worker_id, frame.channel)
                    await _show(hub, worker_id, output.end(frame.channel), shared_by)
                elif frame.channel == CHANNEL_HTTP:
                    # HTTP inspection: broadcast structured JSON as control frame
                    try:
                        http_msg = _http_message(frame.payload)
                    except ValueError as exc:
                        logger.warning("tunnel_bad_http_frame worker_id=%s error=%s", worker_id, type(exc).__name__)
                        continue
                    await hub.touch_activity(worker_id)
                    await hub.broadcast(worker_id, http_msg)
                    await hub.append_event(worker_id, http_msg.get("type", "http"), http_msg)
                else:
                    await _show(hub, worker_id, output.more(frame.channel, frame.payload), shared_by)
        except WebSocketDisconnect:
            # Normal tunnel worker disconnect; the finally block below performs cleanup.
            pass
        except Exception as exc:  # pragma: no cover
            logger.warning("tunnel_ws_error worker_id=%s error=%s", worker_id, type(exc).__name__)
        finally:
            await see_through(hub, _agent_left(hub, websocket, worker_id, registry, cleanup_task, output))


async def _show(hub: TermHub, worker_id: str, text: str, shared_by: WebSocket | None = None) -> None:
    """It is the session's output as any worker's is: activity, for its viewers, and one of its events."""
    if text:
        now = time.time()
        if shared_by is not None:
            # A sharing agent cannot answer snapshot requests. Keep a
            # connection-local tail for the usual per-reader snapshot path.
            async with hub._lock:
                state = hub.registry.get(worker_id)
                if state is None or state.worker_ws is not shared_by:
                    return
                previous = (state.last_snapshot or {}).get("screen", "")
                state.last_snapshot = {
                    "type": "snapshot",
                    "screen": (previous + text)[-SHARE_SCREEN_CHARS:],
                    "ts": now,
                }
        await hub.touch_activity(worker_id)
        await hub.broadcast(worker_id, cast("dict[str, Any]", make_term_frame(text, ts=now)))
        await hub.append_event(worker_id, "term", {"data": text})


def _is_the_tunnels_agent(websocket: WebSocket, provided: str, tokens: dict[str, object]) -> bool:
    """Whether *provided* is the tunnel's token still, from the address it was given to if it is bound to that."""
    address = websocket.client.host if websocket.client is not None else "unknown"
    return tokens.get("issued_ip") in (None, address) and good_until(provided, "worker", tokens) > time.time()


def _none_of_the_tunnels_right(websocket: WebSocket) -> None:
    """Nothing that becomes of the tunnel's token is about this agent."""
    visits = getattr(getattr(websocket.scope.get("app"), "state", None), "uterm_visits", None)
    if visits is not None:
        visits.close(getattr(websocket.state, VISIT))


async def _agent_left(
    hub: TermHub,
    websocket: WebSocket,
    worker_id: str,
    registry: Any,
    cleanup_task: asyncio.Task[None] | None,
    output: _TerminalText,
) -> None:
    """Take a tunnel's agent off the hub, and tell the browsers."""
    # There is none if the agent left while the browsers were told that it came.
    if cleanup_task is not None:
        cleanup_task.cancel()
        await asyncio.wait({cleanup_task})
    should_broadcast, was_hijacked = await hub.deregister_worker(worker_id, websocket)
    state = hub.registry.get(worker_id)
    if registry is not None and (state is None or state.worker_ws is None):
        # Not when this one gave way: the later one is connected.
        await registry.set_tunnel_connected(worker_id, False)
    if should_broadcast:
        hub.metric("ws_disconnect_total")
        hub.metric("ws_disconnect_worker_total")
        if was_hijacked:
            hub.notify_hijack_changed(worker_id, enabled=False, owner=None)
            await hub.broadcast_hijack_state(worker_id)
        await _show(hub, worker_id, output.end_all())
        await hub.broadcast(
            worker_id,
            cast("dict[str, Any]", make_worker_disconnected_frame(worker_id)),
        )
    logger.info("tunnel_worker_disconnected worker_id=%s", worker_id)
    # Prune the now-idle worker entry so the global max_workers cap stops
    # counting this dead tunnel session. Mirrors the regular worker route
    # (websockets_impl.py). prune_if_idle is idempotent and only removes
    # the entry when worker_ws is cleared and no browsers/leases remain.
    await hub.prune_if_idle(worker_id)


class _TerminalText:
    """The text of a tunnel's channels, whose bytes are cut into frames anywhere.

    The bytes of a character that is not whole yet wait for the next frame of
    their channel. What is no UTF-8 becomes a replacement character.
    """

    def __init__(self) -> None:
        self._decoders: dict[int, codecs.IncrementalDecoder] = {}

    def more(self, channel: int, payload: bytes) -> str:
        decoder = self._decoders.setdefault(channel, _new_decoder("replace"))
        return decoder.decode(payload)

    def end(self, channel: int) -> str:
        """What is left of *channel*, which begins anew if it goes on."""
        decoder = self._decoders.pop(channel, None)
        return "" if decoder is None else decoder.decode(b"", final=True)

    def end_all(self) -> str:
        return "".join([self.end(channel) for channel in list(self._decoders)])


def _http_message(payload: bytes) -> dict[str, Any]:
    """The message of an HTTP frame, as it goes to the viewers.

    Raises ``ValueError`` for one they could not read, for it would end their
    connections and the tunnel: one that is no object, holds a number that is not
    finite or half a character, nests too deep or is too long.
    So does one of a type that does not begin with ``http``: the viewers take it
    for the hub's own word, such as who holds the terminal.
    """
    message = loads(payload)
    if not isinstance(message, dict):
        raise ValueError("not a message")
    kind = message.get("type", "http")
    if not isinstance(kind, str) or not kind.startswith("http"):
        raise ValueError("not a message about HTTP")
    message["_channel"] = "http"
    ControlFrameDecoder().feed(encode_control_frame(message))
    return message


async def _handle_control(
    hub: TermHub,
    websocket: WebSocket,
    worker_id: str,
    payload: bytes,
) -> None:
    """Handle a control channel message from the tunnel agent."""
    try:
        msg = decode_control(payload)
    except Exception:
        logger.warning("tunnel_bad_control worker_id=%s", worker_id)
        return

    msg_type = msg.get("type")

    if msg_type == "open":
        mode = msg.get("input_mode", "open")
        if mode in ("hijack", "open") and await hub.set_worker_hello_mode(worker_id, mode):
            await hub.broadcast_hijack_state(worker_id)
        logger.info(
            "tunnel_open worker_id=%s tunnel_type=%s term_size=%s",
            worker_id,
            msg.get("tunnel_type"),
            msg.get("term_size"),
        )
    elif msg_type == "resize":
        logger.debug("tunnel_resize worker_id=%s %sx%s", worker_id, msg.get("cols", 0), msg.get("rows", 0))
    elif msg_type == "close":
        logger.info("tunnel_close worker_id=%s channel=%s", worker_id, msg.get("channel", 1))
    elif msg_type == "snapshot":
        try:
            snapshot = _build_worker_frame("snapshot", msg)
        except (KeyError, TypeError, ValueError) as exc:
            logger.warning("tunnel_bad_snapshot worker_id=%s error=%s", worker_id, type(exc).__name__)
            return
        committed = await hub.commit_snapshot_event(worker_id, snapshot, expected_worker=websocket)
        if committed is not None:
            await hub.broadcast(
                worker_id,
                committed,
                expected_worker=websocket,
                expected_event_seq=int(committed["event_seq"]),
            )
