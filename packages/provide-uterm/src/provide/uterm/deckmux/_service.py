#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""DeckMuxPresence: presence routing + control-transfer service.

Service-shaped extraction of ``DeckMuxMixin`` following the refactor #16
pattern used by :class:`HijackLeaseManager`, :class:`MessageRouter`,
:class:`ConnectionManager`, :class:`PresenceManager`, :class:`StateStore`
and :class:`PollingCoordinator` on the server-side hub.

The service owns the per-worker :class:`PresenceStore` and
:class:`TransferManager` containers, knows whose each open connection is, and
implements the three browser-facing operations (``on_browser_connect``,
``on_browser_disconnect``, ``handle_message``). It holds a back reference to
the host hub for the broadcast call only — every other piece of state lives on
the service itself.

The back reference (rather than a captured callable) matches the Phase
7a/7b shape (:class:`StateStore`, :class:`PollingCoordinator`) and
preserves the existing test-construction pattern where ``_FakeHub``
calls ``_deckmux_init()`` *before* assigning ``self.broadcast``; the
broadcast attribute is resolved lazily at call time, not at service
construction time.

Somebody is present for as long as one of their connections is open, however
still they sit and however many tabs they have. A session's state goes with the
last connection.
"""

from __future__ import annotations

import uuid
from typing import Any

from provide.uterm.deckmux._names import (
    generate_color,
    generate_initials,
    generate_name,
)
from provide.uterm.deckmux._presence import PresenceStore
from provide.uterm.deckmux._protocol import (
    MSG_CONTROL_REQUEST,
    MSG_PRESENCE_UPDATE,
    MSG_QUEUED_INPUT,
    make_control_transfer,
    make_presence_leave,
)
from provide.uterm.deckmux._transfer import TransferManager
from provide.uterm.identity import identity_of

# Attribute name used to stash a stable per-connection anonymous identity on
# the websocket object. Using a private dunder-ish name avoids clashing with
# transport attributes.
_ANON_ID_ATTR = "_deckmux_anon_id"


def _anon_user_id(ws: Any) -> str:
    """Return a stable per-connection anonymous identity for *ws*.

    ``str(id(ws))`` is unsafe: CPython reuses an object's ``id()`` after it
    is garbage-collected, so a freshly-connected browser can collide with a
    disconnected one's id and inherit its presence/ownership. Instead we mint
    a ``uuid4`` once per connection and stash it on the ws, returning the same
    value for the lifetime of that connection object.
    """
    existing = getattr(ws, _ANON_ID_ATTR, None)
    if isinstance(existing, str):
        return existing
    minted = uuid.uuid4().hex
    try:
        setattr(ws, _ANON_ID_ATTR, minted)
    except (AttributeError, TypeError):
        # Some ws objects forbid attribute assignment (e.g. __slots__ without
        # the field). The minted id is still unique per call; for such objects
        # identity stability across calls is not achievable without the stash,
        # but uniqueness (the security property) is preserved.
        return minted
    return minted


def _user_id(ws: Any, principal: Any) -> str:
    """Who the browser is: a name means somebody within a tenant, so the tenant is part of it."""
    return identity_of(principal) or _anon_user_id(ws)


class DeckMuxPresence:
    """Presence + control-transfer service.

    Composed (or held) by a hub via ``DeckMuxMixin`` (or directly). Owns
    per-worker :class:`PresenceStore` and :class:`TransferManager`
    instances and routes the three browser-originated DeckMux messages
    plus the connect/disconnect lifecycle hooks.

    Args:
        hub: The composing host. The service only calls
            ``hub.broadcast(worker_id, msg)`` — looked up lazily so the
            attribute may be assigned to the hub *after*
            ``DeckMuxPresence`` is constructed (matches the existing
            ``_FakeHub`` test pattern).
    """

    __slots__ = ("_hub", "connections", "presence_stores", "transfer_managers")

    def __init__(self, hub: Any) -> None:
        self._hub = hub
        self.presence_stores: dict[str, PresenceStore] = {}
        self.transfer_managers: dict[str, TransferManager] = {}
        # Whose each open connection is, per worker, by the ``id()`` of its
        # websocket: nobody else's until that has disconnected, and then it is gone.
        self.connections: dict[str, dict[int, str]] = {}

    def get_presence_store(self, worker_id: str) -> PresenceStore:
        """Return (creating if needed) the presence store for *worker_id*."""
        if worker_id not in self.presence_stores:
            self.presence_stores[worker_id] = PresenceStore()
        return self.presence_stores[worker_id]

    def get_transfer_manager(
        self,
        worker_id: str,
        config: dict[str, Any] | None = None,
    ) -> TransferManager:
        """Return (creating if needed) the transfer manager for *worker_id*."""
        if worker_id not in self.transfer_managers:
            idle_s = (config or {}).get("auto_transfer_idle_s", 30)
            queue_mode = (config or {}).get("keystroke_queue", "display")
            self.transfer_managers[worker_id] = TransferManager(
                auto_transfer_idle_s=idle_s,
                keystroke_queue_mode=queue_mode,
            )
        return self.transfer_managers[worker_id]

    def sync_config(self, worker_id: str) -> dict[str, Any]:
        """The presence options shared by each browser of a session."""
        return {"auto_transfer_idle_s": 30, "keystroke_queue": "display"}

    async def on_browser_connect(
        self,
        worker_id: str,
        ws: Any,
        role: str,
        principal: Any = None,
    ) -> dict[str, Any] | None:
        """Called when a browser connects. Returns presence_sync message to send."""
        store = self.get_presence_store(worker_id)

        # Generate identity
        user_id = _user_id(ws, principal)
        if principal and hasattr(principal, "subject_id"):
            # Explicit hasattr check rather than ``getattr(..., "")`` so there is
            # no mutatable (and behaviourally-inert under ``or``) default literal.
            if hasattr(principal, "display_name") and principal.display_name:
                name = principal.display_name
            else:
                name = principal.subject_id
        else:
            name = generate_name(user_id)

        self.connections.setdefault(worker_id, {})[id(ws)] = user_id
        present = store.get(user_id)
        if present is None:
            store.add(user_id, name, generate_color(user_id, store.taken_colors()), role, generate_initials(name))
        else:  # Another tab of theirs: what they hold and where they look stays.
            present.role = role

        # Build sync payload for the joining browser
        config = self.sync_config(worker_id)
        result: dict[str, Any] = store.get_sync_payload(config)

        # Broadcast updated sync to all existing browsers so they see the new user.
        # addUser in the frontend is idempotent — re-joining existing users just updates them.
        if store.count > 1:
            await self._hub.broadcast(worker_id, result)

        # Only this browser is told that it is this person. The list does not say
        # so: whoever has another tab open already is not the last one of it.
        return {**result, "your_id": user_id}

    async def on_browser_disconnect(self, worker_id: str, ws: Any) -> None:
        """Called when a browser disconnects. Broadcasts presence_leave with a user's last one."""
        connections = self.connections.get(worker_id, {})
        user_id = connections.pop(id(ws), None)
        if user_id is None or user_id in connections.values():
            return
        self.get_presence_store(worker_id).remove(user_id)
        if not connections:
            self._forget(worker_id)
        await self._hub.broadcast(worker_id, make_presence_leave(user_id))

    async def handle_message(
        self,
        worker_id: str,
        ws: Any,
        msg: dict[str, Any],
        principal: Any = None,
    ) -> None:
        """Route a DeckMux message from a browser."""
        msg_type = msg.get("type")
        store = self.get_presence_store(worker_id)
        user_id = _user_id(ws, principal)

        if msg_type == MSG_PRESENCE_UPDATE:
            fields = {
                k: msg[k]
                for k in (
                    "scroll_line",
                    "scroll_range",
                    "total_lines",
                    "selection",
                    "pin",
                    "typing",
                    "cols",
                    "rows",
                )
                if k in msg
            }
            try:
                user = store.update(user_id, **fields)
            except ValueError:
                # The browser shipped a malformed/oversized ``selection``/``pin``,
                # a ``scroll_range`` that is not a list, or a number that is not
                # finite (the only ValueErrors reachable here
                # — the field set is a fixed allow-list, so "Unknown presence
                # field" cannot fire). Drop the
                # bad update gracefully: no store mutation, no broadcast, and the
                # session stays up instead of tearing down on attacker input.
                user = None
            if user:
                # Broadcast to other browsers
                update_msg = user.to_dict()
                update_msg["type"] = MSG_PRESENCE_UPDATE
                await self._hub.broadcast(worker_id, update_msg)

                # Reset auto-transfer warning if owner is active
                tm = self.get_transfer_manager(worker_id)
                if user.is_owner and fields.get("typing"):
                    tm.reset_warning()

        elif msg_type == MSG_QUEUED_INPUT:
            raw_keys = msg.get("keys", "")
            if not isinstance(raw_keys, str):
                return
            tm = self.get_transfer_manager(worker_id)
            display = tm.queue_keystroke(user_id, raw_keys)
            # Update user's queued_keys for broadcast
            store.update(user_id, queued_keys=display)
            user = store.get(user_id)
            if user:
                update_msg = user.to_dict()
                update_msg["type"] = MSG_PRESENCE_UPDATE
                await self._hub.broadcast(worker_id, update_msg)

        elif msg_type == MSG_CONTROL_REQUEST:
            owner = store.get_owner()
            if owner is None:
                # No one has control — grant immediately
                store.set_owner(user_id)
                tm = self.get_transfer_manager(worker_id)
                transfer = tm.build_transfer_message("", user_id, "handover")
                await self._hub.broadcast(worker_id, transfer)
            elif owner.user_id == user_id:
                # Requester is already the owner — release control
                store.clear_owner()
                transfer = make_control_transfer(user_id, "", "handover")
                await self._hub.broadcast(worker_id, transfer)
            # else: another user owns — ignore the request

    def _forget(self, worker_id: str) -> None:
        """Keep nothing of a session that nobody is left in."""
        del self.connections[worker_id], self.presence_stores[worker_id]
        self.transfer_managers.pop(worker_id, None)
