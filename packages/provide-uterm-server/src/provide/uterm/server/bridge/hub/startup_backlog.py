#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a session says while a browser of it is still being greeted.

The hello, the state of the hijack, who is there and the last screen come first,
and each is as of the browser's registration. So whatever is broadcast after that
is in none of them, and is held for the browser until it has them: output in its
order, up to the screen that stands for it. (docs/decisions/ard-startup-broadcast-window.md)

Two are not held as they are. Of the states of a hijack only that there was one,
because its owner is "me" for one browser and "other" for the rest, so it is made
when it is delivered. And a ``presence_update`` not at all: it says where a cursor
is, and the next one says it again.

What is held has the bound of the browser's outbox, and past it the same happens:
output gives way to the last screen, and a browser for which too much is left even
so is closed.
"""

from __future__ import annotations

import asyncio
from typing import TYPE_CHECKING, Any

from starlette.websockets import WebSocketDisconnect

from provide.telemetry import get_logger
from provide.uterm.deckmux import MSG_CONTROL_TRANSFER, MSG_PRESENCE_LEAVE, MSG_PRESENCE_SYNC, MSG_PRESENCE_UPDATE
from provide.uterm.server.bridge.browser_outbox import CLOSE_TOO_SLOW, CLOSE_TOO_SLOW_REASON, Waiting
from provide.uterm.server.bridge.hub.event_view import policy_redactor
from provide.uterm.server.bridge.hub.router_redaction import _redact_frame_fields
from provide.uterm.server.bridge.identity import only_watches

if TYPE_CHECKING:
    from fastapi import WebSocket

logger = get_logger(__name__)

HIJACK_STATE = "hijack_state"
#: The frames that the output policy is for.
OUTPUT_POLICY_FRAME_TYPES = frozenset({"term", "snapshot", "analysis"})
#: All that says who is in the session, or who types in it from elsewhere: for the
#: people of its tenant, and not for whoever only watches it.
_FRAMES_OF_THE_PEOPLE = frozenset(
    {MSG_PRESENCE_SYNC, MSG_PRESENCE_UPDATE, MSG_PRESENCE_LEAVE, MSG_CONTROL_TRANSFER, "fanout_input"}
)


def is_for(ws: Any, frame: dict[str, Any]) -> bool:
    """Whether the browser is one that *frame* is for."""
    return frame.get("type") not in _FRAMES_OF_THE_PEOPLE or not only_watches(ws)


class StartupBacklog:
    """What one browser is told once it is greeted."""

    # More was said than may wait, and none of it output.
    too_much = False

    def __init__(self) -> None:
        self.waiting = Waiting()

    def hold(self, frame: dict[str, Any], chars: int) -> None:
        """Hold *frame*, which is *chars* long as it is sent."""
        kind = frame.get("type")
        if kind == "snapshot":
            self.waiting.forget(lambda held: held.output)
        elif kind == HIJACK_STATE:
            self.waiting.forget(lambda held: held.frame.get("type") == HIJACK_STATE)
        if not self.waiting.keep(frame, chars, output=kind in {"term", "snapshot"}):
            self.too_much = True


def hold_for_starting_browsers(
    hub: Any, st: Any, frame: dict[str, Any], only: frozenset[WebSocket] | None = None
) -> None:
    """Hold *frame* for every browser of *st* that is still being greeted, or for those of them in *only*.

    Caller must hold ``hub._lock``.
    """
    from provide.uterm.server.bridge.hub.core import _encode_browser_frame

    starting = [
        ws
        for ws in st.browsers
        if ws in hub._startup_pending_browsers and is_for(ws, frame) and (only is None or ws in only)
    ]
    if not starting or frame.get("type") == MSG_PRESENCE_UPDATE:
        return
    chars = len(_encode_browser_frame(frame))
    for ws in starting:
        hub._startup_pending_frames.setdefault(ws, StartupBacklog()).hold(frame, chars)


async def activate_browser_broadcasts(hub: Any, worker_id: str, ws: WebSocket) -> None:
    """Tell *ws* what was held for it, and let it hear the broadcasts from there on.

    It stays pending until nothing is held any more, so that a frame that is
    broadcast meanwhile takes its place behind the others.

    An output policy that cannot be asked ends the connection, and so does a
    browser for which too much is held: both are left to the route.
    """
    while True:
        async with hub._lock:
            backlog = hub._startup_pending_frames.pop(ws, None)
            if backlog is None:
                st = hub.registry.get(worker_id)
                # One that disconnected meanwhile is left pending on purpose.
                if st is not None and ws in st.browsers:
                    hub._startup_pending_browsers.discard(ws)
                return
        if backlog.too_much:
            logger.warning("startup_backlog_too_long", worker_id=worker_id)
            await ws.close(CLOSE_TOO_SLOW, CLOSE_TOO_SLOW_REASON)
            raise WebSocketDisconnect(CLOSE_TOO_SLOW, CLOSE_TOO_SLOW_REASON)
        frames = [held.frame for held in backlog.waiting.frames]
        if backlog.waiting.missed:
            screen = await hub.get_last_snapshot(worker_id)
            frames = [*([] if screen is None else [{**screen, "type": "snapshot"}]), *frames]
        if not await _tell(hub, worker_id, ws, frames):
            return
        if backlog.waiting.missed:
            await hub.request_screen_for(worker_id, ws)


async def _tell(hub: Any, worker_id: str, ws: WebSocket, frames: list[dict[str, Any]]) -> bool:
    """Send *frames* as *ws* may see them now; false if it takes them no more."""
    from provide.uterm.server.bridge.hub import router_impl
    from provide.uterm.server.bridge.hub.core import _encode_browser_frame

    redactor = None
    if hub._output_policy_gate is not None and any(frame.get("type") in OUTPUT_POLICY_FRAME_TYPES for frame in frames):
        context = await hub.prepare_policy_context(ws, worker_id, action="output")
        redactor = await policy_redactor(hub._output_policy_gate, context)
    for held in frames:
        frame = held
        if held.get("type") == HIJACK_STATE:
            frame = await hub.hijack_state_msg_for(worker_id, ws)
        elif redactor is not None:
            frame = _redact_frame_fields(held, redactor)
        try:
            async with asyncio.timeout(router_impl._BROADCAST_SEND_TIMEOUT_S):
                await ws.send_text(_encode_browser_frame(frame))
        except Exception:
            # It is gone. It stays pending, so that no broadcast is sent to it;
            # the route's disconnect handler clears both.
            logger.warning("startup_frame_flush_failed", worker_id=worker_id)
            async with hub._lock:
                hub._startup_pending_frames.pop(ws, None)
            return False
    return True
