#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Advisory control turns. Only the requesting socket may see its buffered keys."""

from __future__ import annotations

import asyncio
import math
from dataclasses import dataclass, field
from time import monotonic as clock
from typing import TYPE_CHECKING, Any

from provide.uterm.deckmux import TransferManager
from provide.uterm.deckmux._protocol import make_control_transfer
from provide.uterm.deckmux._service import DeckMuxPresence

if TYPE_CHECKING:
    from collections.abc import Callable

    from provide.uterm.server.config_schema import SessionDefinition


@dataclass
class Turn:
    started: float = field(default_factory=lambda: clock())
    waiting: dict[Any, str] = field(default_factory=dict)
    buffers: TransferManager = field(default_factory=TransferManager)
    timer: asyncio.Task[None] | None = None
    warned: bool = False

    def cancel(self) -> None:
        if self.timer is not None and self.timer is not asyncio.current_task():
            self.timer.cancel()
        self.timer = None

    def remove(self, ws: Any) -> None:
        self.waiting.pop(ws, None)
        self.buffers.clear_queue(str(id(ws)))


class HostedPresence(DeckMuxPresence):
    def __init__(self, hub: Any, definition: Callable[[str], SessionDefinition | None]) -> None:
        super().__init__(hub)
        self.definition = definition
        self.turns: dict[str, Turn] = {}

    def enabled(self, name: str) -> bool:
        session = self.definition(name)
        return session is None or session.presence

    def sync_config(self, worker_id: str) -> dict[str, Any]:
        session = self.definition(worker_id)
        if session is None:
            return super().sync_config(worker_id)
        return {
            "auto_transfer_idle_s": session.auto_transfer_idle_s,
            "keystroke_queue": session.keystroke_queue,
            "keystroke_replay_confirm": session.keystroke_replay_confirm,
        }

    def reset(self, name: str) -> None:
        turn = self.turns.pop(name, None)
        if turn:
            turn.cancel()
        if name in self.presence_stores:
            self.presence_stores[name].clear_owner()

    def _eligible(self, name: str, ws: Any) -> bool:
        state = self._hub.registry.get(name)
        if state is None or not self.enabled(name):
            return False
        role = state.browsers.get(ws)
        return bool(role == "admin" or (role == "operator" and state.input_mode == "open"))

    def activity(self, name: str, ws: Any) -> None:
        turn = self.turns.get(name)
        if turn:
            owner = self.presence_stores[name].get_owner()
            if owner and owner.user_id == self.connections[name].get(id(ws)):
                turn.started = clock()
                turn.warned = False
                self._schedule(name, turn)

    async def on_browser_disconnect(self, worker_id: str, ws: Any) -> None:
        turn = self.turns.get(worker_id)
        if turn:
            turn.remove(ws)
        await super().on_browser_disconnect(worker_id, ws)
        if turn:
            if worker_id not in self.connections:
                self.reset(worker_id)
            else:
                self._schedule(worker_id, turn)

    async def _tell(self, name: str, frame: dict[str, Any], recipients: set[Any]) -> None:
        if recipients:
            await self._hub.router.broadcast(name, frame, only=frozenset(recipients))

    def _participants(self, name: str) -> dict[Any, str]:
        state = self._hub.registry.get(name)
        ids = self.connections.get(name, {})
        return {ws: ids[id(ws)] for ws in state.browsers if id(ws) in ids} if state else {}

    async def _transfer(self, name: str, turn: Turn, ws: Any, *, idle: bool = False) -> None:
        store = self.presence_stores[name]
        owner = store.get_owner()
        old = owner.user_id if owner else ""
        others = self._participants(name)
        target = others.get(ws, "")
        keys = ""
        if target:
            store.set_owner(target)
            key = str(id(ws))
            if self.sync_config(name)["keystroke_queue"] == "replay":
                keys = turn.buffers.flush_queue(key)
            else:
                keys = turn.buffers.get_queue_display(key)
            turn.remove(ws)
            for peer, user in list(turn.waiting.items()):
                if user == target:
                    turn.remove(peer)
        else:
            store.clear_owner()
        turn.started = clock()
        turn.warned = False
        self._schedule(name, turn)
        frame = make_control_transfer(old, target, "auto_idle" if idle else "handover")
        await self._tell(name, frame, set(others) - ({ws} if keys else set()))
        if (
            keys
            and self.turns.get(name) is turn
            and self._eligible(name, ws)
            and (current := store.get_owner()) is not None
            and current.user_id == target
            and self.connections.get(name, {}).get(id(ws)) == target
        ):
            await self._tell(name, {**frame, "queued_keys": keys}, {ws})

    def _schedule(self, name: str, turn: Turn) -> None:
        turn.cancel()
        limit = self.sync_config(name)["auto_transfer_idle_s"]
        if not turn.waiting or limit <= 0 or not self.presence_stores[name].get_owner():
            turn.warned = False
            return
        delay = limit - (0 if turn.warned else 10) - (clock() - turn.started)

        async def later() -> None:
            await asyncio.sleep(max(0, min(delay, 86400)))
            if turn.timer is asyncio.current_task():
                turn.timer = None
                await self.tick(name)

        turn.timer = asyncio.create_task(later())

    async def tick(self, name: str) -> None:
        turn = self.turns[name]
        owner = self.presence_stores[name].get_owner()
        for peer in list(turn.waiting):
            if not self._eligible(name, peer):
                turn.remove(peer)
        limit = self.sync_config(name)["auto_transfer_idle_s"]
        if not owner or not turn.waiting or limit <= 0:
            self._schedule(name, turn)
            return
        peer = next(iter(turn.waiting))
        left = limit - (clock() - turn.started)
        if left <= 0:
            await self._transfer(name, turn, peer, idle=True)
            return
        if left <= 10 and not turn.warned:
            turn.warned = True
            self._schedule(name, turn)
            await self._tell(
                name,
                {
                    "type": "auto_transfer_warning",
                    "from_user_id": owner.user_id,
                    "to_user_id": turn.waiting[peer],
                    "seconds_remaining": math.ceil(left),
                },
                {ws for ws, user in self._participants(name).items() if user == owner.user_id},
            )
        else:
            self._schedule(name, turn)

    async def handle_message(self, worker_id: str, ws: Any, msg: dict[str, Any], principal: Any = None) -> None:
        user = self.connections.get(worker_id, {}).get(id(ws))
        if user is None or not self.enabled(worker_id):
            return
        kind = msg.get("type")
        if kind == "presence_update":
            if msg.get("typing") is True:
                self.activity(worker_id, ws)
            await super().handle_message(worker_id, ws, msg, principal)
            return
        if not self._eligible(worker_id, ws):
            return
        turn = self.turns.setdefault(worker_id, Turn())
        owner = self.presence_stores[worker_id].get_owner()
        mine = owner is not None and owner.user_id == user
        if kind == "control_request":
            if not owner or mine:
                await self._transfer(worker_id, turn, None if mine else ws)
                return
            turn.waiting[ws] = user
            self._schedule(worker_id, turn)
        elif kind == "queued_input" and not mine:
            keys = msg.get("keys")
            if isinstance(keys, str) and keys:
                display = turn.buffers.queue_keystroke(str(id(ws)), keys)
                turn.waiting[ws] = user
                self._schedule(worker_id, turn)
                await self._tell(worker_id, {"type": "presence_update", "user_id": user, "queued_keys": display}, {ws})
