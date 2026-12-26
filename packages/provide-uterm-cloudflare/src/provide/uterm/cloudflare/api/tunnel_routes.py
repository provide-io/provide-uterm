#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tunnel binary frame handler for the CF Durable Object.

Bridges binary tunnel frames to the existing SessionRuntime browser
multiplexing, hijack, and recording infrastructure.
"""

from __future__ import annotations

import json
import logging
import time
from typing import TYPE_CHECKING, Any

from provide.uterm.cloudflare._json_nesting import MAX_FRAME_NESTING, loads

from provide.uterm.control_channel import ControlFrameDecoder, encode_control_frame

if TYPE_CHECKING:
    from provide.uterm.cloudflare.contracts import RuntimeProtocol

logger = logging.getLogger(__name__)

_CHANNEL_CONTROL = 0x00
_CHANNEL_DATA = 0x01
_CHANNEL_HTTP = 0x03
_FLAG_EOF = 0x01
_MIN_FRAME = 2
_HTTP_COMMANDS = frozenset({"http_action", "http_intercept_toggle", "http_inspect_toggle"})


def is_tunnel_message(message: Any) -> bool:
    """Return True if the message is a binary tunnel frame."""
    return isinstance(message, (bytes, bytearray, memoryview))


def decode_tunnel_frame(data: bytes) -> tuple[int, int, bytes]:
    """Decode a binary tunnel frame -> (channel, flags, payload)."""
    if len(data) < _MIN_FRAME:
        return (-1, 0, b"")
    return (data[0], data[1], data[_MIN_FRAME:])


def encode_for_agent(message: dict[str, Any]) -> bytes | None:
    """What a session tells its worker, as a frame for the agent of a tunnel.

    As on the hosted server: what is typed on the terminal's channel, a command
    of the HTTP inspection on that one, and ``None`` for all that an agent has
    no use for.
    """
    kind = message.get("type")
    if kind == "input":
        return bytes([_CHANNEL_DATA, 0]) + str(message.get("data", "")).encode("utf-8")
    if kind in _HTTP_COMMANDS:
        return bytes([_CHANNEL_HTTP, 0]) + json.dumps(message, separators=(",", ":")).encode("utf-8")
    return None


async def handle_tunnel_message(
    runtime: RuntimeProtocol,
    ws: object,
    message: bytes,
) -> None:
    """Process a binary tunnel frame from the tunnel agent."""
    channel, flags, payload = decode_tunnel_frame(message)

    if channel == _CHANNEL_CONTROL:
        await _handle_control(runtime, ws, payload)
        return

    if flags & _FLAG_EOF:
        logger.info("tunnel EOF on channel %d for worker_id=%s", channel, runtime.worker_id)
        return

    if channel == _CHANNEL_HTTP and payload:
        http_msg = _http_message(payload)
        if http_msg is None:
            logger.warning("tunnel_bad_http_frame worker_id=%s", runtime.worker_id)
            return
        await runtime.broadcast_worker_frame(http_msg)
        return

    if channel >= _CHANNEL_DATA and payload:
        text = payload.decode("utf-8", errors="replace")
        frame = {"type": "term", "data": text, "ts": time.time()}
        await runtime.broadcast_worker_frame(frame)
        if runtime.last_snapshot is None:
            runtime.last_snapshot = {"type": "snapshot", "screen": text, "ts": time.time()}
        else:
            screen = str(runtime.last_snapshot.get("screen", "")) + text
            if len(screen) > 32768:
                screen = screen[-32768:]
            runtime.last_snapshot = {"type": "snapshot", "screen": screen, "ts": time.time()}


def _http_message(payload: bytes) -> dict[str, Any] | None:
    """The message of an HTTP frame, as it goes to the browsers, or ``None``.

    None but those of HTTP inspection, whose type begins with ``http``: a
    browser takes any other for the session's own word, ``hijack_state`` for
    one. And none that a browser could not read, for that would end its
    connection, and sending one the tunnel's.
    """
    message = _object(payload)
    kind = message.get("type", "http") if message is not None else None
    if message is None or not isinstance(kind, str) or not kind.startswith("http"):
        return None
    message["_channel"] = "http"
    try:
        ControlFrameDecoder().feed(encode_control_frame(message))
    except (ValueError, RecursionError):
        return None
    return message


def _object(payload: bytes) -> dict[str, Any] | None:
    """What a tunnel agent says in JSON, or ``None`` if that is not an object."""
    try:
        value = loads(payload, MAX_FRAME_NESTING)
    except (ValueError, RecursionError):
        return None
    return value if isinstance(value, dict) else None


async def _handle_control(runtime: RuntimeProtocol, _ws: object, payload: bytes) -> None:
    """Handle a control channel message from the tunnel agent."""
    msg = _object(payload)
    if msg is None:
        logger.warning("invalid tunnel control payload from worker_id=%s", runtime.worker_id)
        return

    msg_type = msg.get("type")
    if msg_type == "open":
        runtime.lifecycle_state = "running"
        logger.info(
            "tunnel open: type=%s channel=%s term_size=%s worker_id=%s",
            msg.get("tunnel_type"),
            msg.get("channel", 1),
            msg.get("term_size"),
            runtime.worker_id,
        )
    elif msg_type == "resize":
        logger.debug("tunnel resize: %sx%s worker_id=%s", msg.get("cols", 80), msg.get("rows", 24), runtime.worker_id)
    elif msg_type == "close":
        logger.info("tunnel close channel %s for worker_id=%s", msg.get("channel", 1), runtime.worker_id)
    elif msg_type == "error":
        logger.warning("tunnel error from agent: %s worker_id=%s", msg.get("message", "unknown"), runtime.worker_id)
    else:
        logger.debug("unknown tunnel control type=%s worker_id=%s", msg_type, runtime.worker_id)
