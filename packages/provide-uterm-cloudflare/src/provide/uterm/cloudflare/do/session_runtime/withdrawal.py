#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""What is open with a right, and ends with it, for SessionRuntime.

As ``provide.uterm.server.withdrawal``, as far as a Worker has what that is
about: a terminal, a lease taken over HTTP, and the socket of a tunnel's agent.
No request waits here for something to happen, and no policy engine is asked.

What somebody came with is not sent again. It is written down who they are and
which link they had, and they are asked the same as at the door: when the links
or the session change, when the link or their sign-in ends, and with every
alarm, for a change that the object could not be told of.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import time
from typing import TYPE_CHECKING, Any, cast

from provide.telemetry import get_logger
from provide.uterm.cloudflare.auth.visitor import CHANGED, LINK_ENDED, SIGNED_OUT, TUNNEL_ENDED, Visitor

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from provide.uterm.cloudflare.auth.visitor import End, Link, Rights
    from provide.uterm.cloudflare.cf_types import CFWebSocket
    from provide.uterm.cloudflare.contracts import RuntimeProtocol
    from provide.uterm.cloudflare.do.persistence import schedule_alarm
    from provide.uterm.cloudflare.state.registry import KV_REFRESH_S
else:
    try:
        from provide.uterm.cloudflare.do.persistence import schedule_alarm
        from provide.uterm.cloudflare.state.registry import KV_REFRESH_S
    except Exception:  # pragma: no cover
        from do.persistence import schedule_alarm  # type: ignore[import-not-found,no-redef]
        from state.registry import KV_REFRESH_S  # type: ignore[import-not-found,no-redef]

logger = get_logger(__name__)


_ROLES = ("viewer", "operator", "admin")

# A link is good up to the moment that it says, so it is over right after it.
# An alarm is set to a whole millisecond, the one before: this leads past it.
_PAST_IT_S = 0.0015
# Later than this the runtime counts no alarm: 2200-01-01.
_LAST_ALARM_S = 7_258_118_400.0
# An alarm that is this much overdue has failed for good.
_ALARM_IS_LOST_S = 2 * KV_REFRESH_S

# Where the object keeps who took the lease, and what its alarm is set to.
_LEASE_VISITOR = "_lease_visitor"
_ALARM_AT = "_alarm_at"


class _WithdrawalMixin:
    """Mixin that ends for SessionRuntime what is open without a right to it, and has its alarm."""

    if TYPE_CHECKING:
        turns: Any
        config: Any
        last_snapshot: Any
        _is_tunnel: Any
        ctx: Any
        store: Any
        worker_id: str
        hijack: Any
        worker_ws: CFWebSocket | None
        raw_sockets: dict[str, CFWebSocket]
        _alarm_at: float | None
        _deleted_at: float | None
        _ended_sockets: set[str]
        _leaving: set[asyncio.Task[None]]
        _entry_due_at: float
        _registry_unreadable: bool
        _tunnel_worker_token_hash: str | None
        _ushell: Any
        catch_up_shell: Any
        _all_live_sockets: Any
        _attachment_data: Any
        _part_with: Any
        _only_watches: Any
        _socket_browser_role: Any
        _socket_role: Any
        broadcast_hijack_state: Any
        clear_lease: Any
        end_expired_lease: Any
        input_delivery_guard: Any
        push_worker_control: Any
        report_to_registry: Any
        ws_key: Any

        async def _ensure_entry(self) -> None: ...
        def is_link_good(self, link: Link) -> bool: ...
        def rights_of(self, visitor: Visitor) -> Rights: ...

    # -- judging -------------------------------------------------------------

    def end_of(self, visitor: Visitor | None, role: str, *, only_watches: bool = False) -> End | None:
        """How something ends that *visitor* was let in to with that *role*, if it does.

        Nothing is left of somebody who is not known.
        """
        if visitor is None:
            return CHANGED
        if visitor.principal is not None and (visitor.principal.signed_in_until or float("inf")) <= time.time():
            # Also with a link that is still good: there may be a new sign-in,
            # and only whoever comes back can say so.
            return SIGNED_OUT
        rights = self.rights_of(visitor)
        if not (rights.there and rights.reads):
            return CHANGED if visitor.link is None or self.is_link_good(visitor.link) else LINK_ENDED
        less = _ROLES.index(rights.role) < _ROLES.index(role) or (rights.only_watches and not only_watches)
        return CHANGED if less else None

    async def end_without_right(self) -> None:
        """End what is open without a right to it, and be woken when the next right ends."""
        workers, browsers = self._who_is_there()
        ends = [(ws, TUNNEL_ENDED) for ws in workers if self._is_taken_back(self._visitor_on(ws))]
        for ws in browsers:
            visitor = self._visitor_on(ws)
            end = self.end_of(visitor, self._socket_browser_role(ws), only_watches=self._only_watches(ws))
            if end is None:
                self.wake_for(cast("Visitor", visitor))
            else:
                ends.append((ws, end))
        for ws, end in ends:
            with contextlib.suppress(Exception):
                ws.close(end.code, end.reason)
        # Nobody who goes is told of the others.
        for ws, _ in ends:
            self._ended_sockets.add(self.ws_key(ws))
            await self._part_with(ws, "stopped")
        async with self.input_delivery_guard():
            hijack_id, holder = self._lease_holder()
            if holder is None:
                return
            if self.end_of(holder, "admin") is None:
                self.wake_for(holder)
                return
            logger.info("lease ended with the right to it worker_id=%s", self.worker_id)
            self.hijack.release(hijack_id)
            self.clear_lease()
            await self.push_worker_control("resume", owner="access_withdrawn", lease_s=0)
        await self.broadcast_hijack_state()

    def hang_up(self, ws: CFWebSocket, end: End) -> None:
        """End what a browser has open. It leaves by itself: whoever sends something may keep others waiting."""
        with contextlib.suppress(Exception):
            ws.close(end.code, end.reason)
        self._ended_sockets.add(self.ws_key(ws))
        leaving = asyncio.create_task(self._part_with(ws, "stopped"))
        self._leaving.add(leaving)
        leaving.add_done_callback(self._leaving.discard)

    def _who_is_there(self) -> tuple[list[CFWebSocket], list[CFWebSocket]]:
        """The worker with whoever else came as one, and the browsers."""
        workers = [ws for ws in (self.worker_ws, *self.raw_sockets.values()) if ws is not None]
        known = {self.ws_key(ws) for ws in workers}
        return workers, [
            ws for ws in self._all_live_sockets() if self._socket_role(ws) == "browser" and self.ws_key(ws) not in known
        ]

    def _is_taken_back(self, visitor: Visitor | None) -> bool:
        """Whether the token was taken back that a worker came with.

        That it has run out ends nobody who is there: a program that is being
        shared does not die with it. That the registry does not answer says
        nothing either.
        """
        came_with = visitor and visitor.tunnel
        return bool(came_with) and not self._registry_unreadable and came_with != self._tunnel_worker_token_hash

    def _visitor_on(self, ws: CFWebSocket) -> Visitor | None:
        """Who opened a socket, unless that could not be written down."""
        try:
            return Visitor.read(loads(self._attachment_data(ws)["visitor"]))
        except Exception:
            return getattr(ws, "_ut_visitor", None)

    # -- a lease ---------------------------------------------------------------

    def remember_holder(self, hijack_id: str, visitor: Visitor) -> None:
        """Write down who took a lease over HTTP."""
        self._keep(_LEASE_VISITOR, {"hijack_id": hijack_id, "visitor": visitor.written()})
        self.wake_for(visitor)

    def _lease_holder(self) -> tuple[str, Visitor | None]:
        """The lease, and who has it if they took it over HTTP."""
        holder = (self.store.load_tunnel_invite_state(self.worker_id) or {}).get(_LEASE_VISITOR)
        active = self.hijack.session
        if holder is None or active is None or holder["hijack_id"] != active.hijack_id:
            return "", None
        return active.hijack_id, Visitor.read(holder["visitor"])

    def carry_over(self, visitor: Visitor) -> None:
        """Have the lease last as long as the sign-in of whoever uses it, if that is a newer one of whoever took it.

        From then on they hold it with all that they came with now. Another
        person's never does that, though they may use the lease, and nor does a
        use that was refused.
        """
        hijack_id, holder = self._lease_holder()
        if holder is None or holder.principal is None or visitor.principal is None:
            return
        # They may have lost the right while they were waiting.
        if visitor.principal.outlasts(holder.principal) and self.end_of(visitor, "admin") is None:
            self.remember_holder(hijack_id, visitor)

    # -- the alarm ---------------------------------------------------------------

    def _keep(self, name: str, value: Any) -> None:
        kept = self.store.load_tunnel_invite_state(self.worker_id) or {}
        self.store.save_tunnel_invite_state(self.worker_id, {**kept, name: value})

    def _tunnel_changed(self, ws: CFWebSocket | None, *, joining: bool) -> None:
        """Start retention at disconnect, or cancel it when another worker takes over."""
        self.turns.reset()
        if ws is not None and self._is_tunnel(ws):
            self.last_snapshot = None
            if not joining:
                due = time.time() + self.config.session_retention_s
                self._keep("_tunnel_due", due)
                self.wake_at(due)
                return
        if joining and self._tunnel_due() is not None:
            self._keep("_tunnel_due", None)

    def _tunnel_due(self) -> float | None:
        return (self.store.load_tunnel_invite_state(self.worker_id) or {}).get("_tunnel_due")

    def wake_at(self, at: float) -> None:
        """Have the alarm go off no later than at *at*, in seconds since 1970.

        There is one for everything, so it is only ever moved forward. Whoever is
        woken too early looks again. What it is set to is kept in the database,
        for nothing that does not wait can ask the runtime.
        """
        at = min(at, _LAST_ALARM_S)
        if self._alarm_at is not None and time.time() - _ALARM_IS_LOST_S < self._alarm_at <= at:
            return
        self._alarm_at = at
        self._keep(_ALARM_AT, at)
        schedule_alarm(self.ctx, at)

    def wake_for(self, visitor: Visitor) -> None:
        """Be woken when somebody's sign-in ends, or their link. Whoever goes on without that was judged by it."""
        if visitor.principal is not None and visitor.principal.signed_in_until is not None:
            self.wake_at(visitor.principal.signed_in_until)
        link = visitor.link
        if link is not None and link.expires_at is not None and link.expires_at >= time.time():
            self.wake_at(link.expires_at + _PAST_IT_S)
        if link is not None or visitor.tunnel is not None:
            # The object may not have been reached when the token was taken back.
            self.wake_at(time.time() + KV_REFRESH_S)

    def _somebody_came_by_a_token(self) -> bool:
        """Whether something is open, or held, by one of the tunnel's tokens."""
        workers, browsers = self._who_is_there()
        visitors = [self._lease_holder()[1], *map(self._visitor_on, [*workers, *browsers])]
        return any(visitor is not None and (visitor.link or visitor.tunnel) for visitor in visitors)

    async def alarm(self) -> None:
        if self._deleted_at is not None:
            return
        self._alarm_at = None
        self._keep(_ALARM_AT, None)
        due = self._tunnel_due()
        if due is not None:
            if due <= time.time():
                from provide.uterm.cloudflare.api.http_routes._session import delete_session

                await delete_session(cast("RuntimeProtocol", self), due=due)
                if self._deleted_at is not None:
                    return
            else:
                self.wake_at(due)
        await self.catch_up_shell()
        async with self.input_delivery_guard():
            expired = await self.end_expired_lease()
        if expired:
            await self.broadcast_hijack_state()
        by_a_token = self._somebody_came_by_a_token()
        if by_a_token:
            # What became of the tunnel's tokens the registry knows.
            self._entry_due_at = float("-inf")
            await self._ensure_entry()
        await self.end_without_right()
        lease = self.hijack.session
        if lease is not None:
            self.wake_at(time.time() + lease.lease_expires_at - time.monotonic())
        connected = self.worker_ws is not None or self._ushell is not None
        if not await self.report_to_registry(connected=connected) or connected or by_a_token:
            self.wake_at(time.time() + KV_REFRESH_S)


def visitor_text(visitor: Visitor) -> str:
    """*visitor* as it stands on a socket, where every field is text."""
    return json.dumps(visitor.written(), separators=(",", ":"))
