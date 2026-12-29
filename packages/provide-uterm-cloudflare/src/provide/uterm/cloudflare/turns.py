#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Advisory control in memory only. A sleeping object forgets its owner and queues.

A turn is not a lease. No key goes into the socket attachment, event log or KV,
and only the browser that queued it can receive it back.
"""

from __future__ import annotations

import asyncio
import math
from time import monotonic as clock
from typing import Any

from provide.uterm.deckmux import TransferManager
from provide.uterm.deckmux._protocol import make_control_transfer

FIELDS = ("presence", "auto_transfer_idle_s", "keystroke_queue", "keystroke_replay_confirm")


def problem(body: dict[str, Any]) -> str | None:
    for key in ("presence", "keystroke_replay_confirm"):
        if key in body and not isinstance(body[key], bool):
            return f"{key} must be a boolean"
    idle = body.get("auto_transfer_idle_s", 30)
    if isinstance(idle, bool) or not isinstance(idle, int) or idle < 0:
        return "auto_transfer_idle_s must be a non-negative integer"
    if body.get("keystroke_queue", "display") not in ("display", "replay"):
        return "keystroke_queue must be 'display' or 'replay'"
    return None


class Turns:
    def __init__(self, runtime: Any):
        self.rt = runtime
        self.overrides: dict[str, Any] = {}
        self.timer: asyncio.Task[None] | None = None
        self.waiting: dict[str, None] = {}
        self.reset()

    def settings(self) -> dict[str, Any]:
        return {key: self.overrides.get(key, getattr(self.rt.config, "deckmux_" + key)) for key in FIELDS[1:]}

    def reset(self) -> None:
        self.owner = ""
        self.buffers = TransferManager()
        self.waiting.clear()
        self.started = clock()
        self.warned = False
        self._schedule()

    def leave(self, key: str) -> None:
        self.waiting.pop(key, None)
        self.buffers.clear_queue(key)
        if self.owner == key:
            self.owner = ""
        self._schedule()

    def activity(self, ws: Any) -> None:
        if self.rt.ws_key(ws) == self.owner:
            self.started = clock()
            self.warned = False
            self._schedule()

    def _eligible(self, ws: Any) -> bool:
        role = self.rt._socket_browser_role(ws)
        return bool(
            self.rt._meets_people(ws) and (role == "admin" or (role == "operator" and self.rt.input_mode == "open"))
        )

    def _people(self) -> dict[str, Any]:
        return {
            self.rt.ws_key(ws): ws
            for ws in self.rt._all_live_sockets()
            if self.rt._socket_role(ws) == "browser" and self.rt._meets_people(ws)
        }

    async def handle(self, ws: Any, frame: dict[str, Any]) -> None:
        if not self._eligible(ws):
            return
        key = self.rt.ws_key(ws)
        if frame["type"] == "control_request":
            if not self.owner or self.owner == key:
                await self._transfer("" if self.owner else key)
                return
            self.waiting[key] = None
            self._schedule()
        elif not self.owner:
            # An evicted runtime can leave a browser remembering an old turn.
            await self.rt._maybe_send_presence_sync(ws)
        elif key != self.owner:
            keys = frame.get("keys")
            if isinstance(keys, str) and keys:
                display = self.buffers.queue_keystroke(key, keys)
                self.waiting[key] = None
                self._schedule()
                await self.rt.send_ws(ws, {"type": "presence_update", "user_id": key, "queued_keys": display})

    def _schedule(self) -> None:
        if self.timer:
            self.timer.cancel()
            self.timer = None
        if not self.owner or not self.waiting:
            self.warned = False
            return
        limit = self.settings()["auto_transfer_idle_s"]
        if limit <= 0:
            return
        delay = limit - (0 if self.warned else 10) - (clock() - self.started)

        async def later() -> None:
            await asyncio.sleep(max(0, min(delay, 86400)))
            self.timer = None
            await self.tick()

        self.timer = asyncio.create_task(later())

    async def tick(self) -> None:
        people = self._people()
        if self.owner not in people:
            self.reset()
            return
        for key in list(self.waiting):
            if key not in people or not self._eligible(people[key]):
                self.leave(key)
                continue
            left = self.settings()["auto_transfer_idle_s"] - (clock() - self.started)
            if left <= 0:
                await self._transfer(key, idle=True)
                return
            if left <= 10 and not self.warned:
                self.warned = True
                self._schedule()
                await self.rt.send_ws(
                    people[self.owner],
                    {
                        "type": "auto_transfer_warning",
                        "from_user_id": self.owner,
                        "to_user_id": key,
                        "seconds_remaining": math.ceil(left),
                    },
                )
                return
            break
        self._schedule()

    async def _transfer(self, key: str, *, idle: bool = False) -> None:
        old, self.owner = self.owner, key
        self.started = clock()
        self.warned = False
        self.waiting.pop(key, None)
        keys = (
            self.buffers.flush_queue(key)
            if self.settings()["keystroke_queue"] == "replay"
            else self.buffers.get_queue_display(key)
        )
        self.buffers.clear_queue(key)
        self._schedule()
        for user, ws in self._people().items():
            if self.owner != key:
                return
            frame = make_control_transfer(
                old, key, "auto_idle" if idle else "handover", keys if user == key and self._eligible(ws) else ""
            )
            try:
                await self.rt.send_ws(ws, frame)
            except Exception:
                await self.rt.remove_browser_socket(ws)
