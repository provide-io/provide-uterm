#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""SessionRuntime request handling, broadcasts, worker I/O and alarms."""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import secrets
import time
import uuid
from typing import TYPE_CHECKING, Any, cast

from provide.telemetry import get_tracer
from provide.uterm.cloudflare._session_ids import is_a_shell, is_generated_shell
from provide.uterm.cloudflare.api._body import read_text
from provide.uterm.cloudflare.auth.visitor import READS_TOO_SLOWLY

from provide.uterm.bridge.contracts import (
    SCREEN_QUESTION_LOST_S,
    SCREEN_QUESTION_PREFIX,
    WORKER_REPLACED_CLOSE_CODE,
    WORKER_REPLACED_REASON,
)
from provide.uterm.control_channel import encode_control_frame, encode_terminal_data
from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator

    from provide.uterm.cloudflare.bridge.hijack import HijackSession
    from provide.uterm.cloudflare.cf_types import CFWebSocket
    from provide.uterm.cloudflare.do._webhooks import fire_webhooks
    from provide.uterm.cloudflare.do.persistence import clear_lease as _clear_lease
    from provide.uterm.cloudflare.do.persistence import persist_lease as _persist_lease
    from provide.uterm.cloudflare.do.ushell import SessionShell, end_shell
    from provide.uterm.cloudflare.state.registry import KV_REFRESH_S, is_described, update_kv_session
    from provide.uterm.cloudflare.state.store import LeaseRecord
else:
    try:
        from provide.uterm.cloudflare.bridge.hijack import HijackSession
        from provide.uterm.cloudflare.cf_types import CFWebSocket
        from provide.uterm.cloudflare.do._webhooks import fire_webhooks
        from provide.uterm.cloudflare.do.persistence import clear_lease as _clear_lease
        from provide.uterm.cloudflare.do.persistence import persist_lease as _persist_lease
        from provide.uterm.cloudflare.do.ushell import end_shell
        from provide.uterm.cloudflare.state.registry import KV_REFRESH_S, is_described, update_kv_session
        from provide.uterm.cloudflare.state.store import LeaseRecord
    except Exception:  # pragma: no cover
        from bridge.hijack import HijackSession
        from cf_types import CFWebSocket  # noqa: TC002
        from do._webhooks import fire_webhooks
        from do.persistence import clear_lease as _clear_lease
        from do.persistence import persist_lease as _persist_lease
        from do.ushell import end_shell
        from state.registry import KV_REFRESH_S, is_described, update_kv_session
        from state.store import LeaseRecord

from .flow_control import PAUSE as _FLOW_PAUSE
from .flow_control import RESUME as _FLOW_RESUME

if TYPE_CHECKING:
    from provide.uterm.cloudflare.auth.visitor import End
    from provide.uterm.cloudflare.contracts import RuntimeProtocol

    from .flow_control import FlowController


logger = logging.getLogger(__name__)
tracer = get_tracer(__name__)

_WORKER_SEND_TIMEOUT_S = 5.0
# ``readyState`` of a socket that is open.
_OPEN = 1

# Cap on concurrent in-flight webhook-delivery tasks. Delivery is offloaded off
# the broadcast critical path (so a slow webhook can't stall the DO frame loop);
# this bounds how many can pile up before new ones are dropped — preventing an
# unbounded task/fetch backlog under a high-throughput stream.
_MAX_INFLIGHT_WEBHOOKS = 64


def _mono_to_wall(mono: float | None) -> float | None:
    """Convert a monotonic timestamp to wall-clock for API/WS responses."""
    if mono is None:
        return None
    return mono + (time.time() - time.monotonic())


def _wall_to_mono(wall: float) -> float:
    """Convert a persisted wall-clock timestamp back to a monotonic timestamp.

    Persisted leases are stored as wall-clock so they survive a DO restart; the
    in-memory HijackSession uses monotonic time for countdown/alarm scheduling.
    """
    return wall - (time.time() - time.monotonic())


def _utf8_len(text: str) -> int:
    """How many bytes *text* is on the wire, which is what a browser counts."""
    return len(text) if text.isascii() else len(text.encode("utf-8", errors="surrogatepass"))


def _owner_name(owner: str) -> str:
    """Who holds a lease, as others may know it.

    A browser holds one in the name of its resume token, and whoever has that
    takes the browser's place.
    """
    return "browser" if owner.startswith("browser:") else owner


class _SessionRuntimeIoMixin:
    """Mixin providing request helpers, broadcast, worker I/O, and alarm for SessionRuntime.

    The attributes below are *type-only* declarations describing what the
    composing ``SessionRuntime`` class initialises elsewhere — the mixin
    itself never assigns them. Matches the cross-mixin pattern used by
    the server-side hub mixins.
    """

    if TYPE_CHECKING:
        worker_id: str
        max_buffer_bytes: int
        _queue_bytes: int
        _flow: FlowController
        _flow_watch: asyncio.Task[None] | None
        _webhook_tasks: set[asyncio.Task[None]]
        store: Any
        ctx: Any
        meta: Any
        _meta_stored: bool
        _deleted_at: float | None
        lifecycle_state: str
        hijack: Any
        input_mode: str
        browser_sockets: Any
        browser_hijack_owner: Any
        browser_resume_tokens: dict[str, str]
        worker_ws: Any
        _credentials_at: float
        turns: Any
        _alarm_at: float | None
        _entry_lock: Any
        _ushell: SessionShell | None
        _typed_before: str | None
        _leaving: set[asyncio.Task[None]]
        raw_sockets: Any
        env: Any
        last_snapshot: Any
        _awaiting_screen: set[str]
        _screen_asked_at: float | None
        _input_delivery_lock: asyncio.Lock
        _worker_generation: str | None
        _runtime_incarnation: str
        _runtime_activation_seq: int
        _runtime_activation_recorded: bool

        def ws_key(self, ws: Any) -> Any: ...
        def _socket_role(self, ws: Any) -> str: ...
        def _remove_ws(self, ws: Any) -> None: ...
        def _socket_browser_role(self, ws: Any) -> str: ...
        def _socket_worker_generation(self, ws: Any) -> str | None: ...
        def _restore_browser_identity(self, ws: Any) -> None: ...
        def _only_watches(self, ws: Any) -> bool: ...
        def _serialize_socket_attachment(self, ws: Any, **kwargs: Any) -> None: ...
        def _set_browser_ownership_attachment(
            self,
            ws: Any,
            hijack_id: str | None,
            *,
            resume_token: str | None = None,
            browser_role: str | None = None,
        ) -> None: ...
        async def _send_text(self, ws: CFWebSocket, payload: str) -> None: ...
        async def send_ws(self, ws: CFWebSocket, payload: dict[str, Any]) -> None: ...
        def _is_tunnel(self, ws: CFWebSocket) -> bool: ...
        def _attachment_data(self, ws: CFWebSocket) -> dict[str, str]: ...
        def _tunnel_changed(self, ws: CFWebSocket | None, *, joining: bool) -> None: ...
        def wake_at(self, at: float) -> None: ...
        def hang_up(self, ws: CFWebSocket, end: End) -> None: ...

    @contextlib.asynccontextmanager
    async def input_delivery_guard(self) -> AsyncGenerator[None]:
        """Serialize ownership decisions, worker delivery, and lease changes."""
        async with self._input_delivery_lock:
            yield

    async def register_worker_socket(self, ws: CFWebSocket) -> bool:
        """Install a new worker generation and reapply an active pause first."""
        async with self.input_delivery_guard():
            if self._deleted_at is not None:
                ws.close(1001, "session deleted")
                return False
            generation = self._socket_worker_generation(ws) or secrets.token_urlsafe(18)
            if self.worker_ws is ws and self._worker_generation == generation:
                return True
            active = self.hijack.session
            if active is not None:
                remaining_s = max(1, int(active.lease_expires_at - time.monotonic()))
                try:
                    await asyncio.wait_for(
                        self.send_ws(
                            ws,
                            {
                                "type": "control",
                                "action": "pause",
                                "owner": _owner_name(active.owner),
                                "lease_s": remaining_s,
                                "ts": time.time(),
                            },
                        ),
                        timeout=_WORKER_SEND_TIMEOUT_S,
                    )
                except Exception as exc:
                    logger.warning("replacement worker pause failed worker_id=%s: %s", self.worker_id, exc)
                    with contextlib.suppress(Exception):
                        ws.close(1011, "failed to restore active lease")
                    return False
            old_worker = self.worker_ws
            try:
                self._serialize_socket_attachment(
                    ws,
                    role="worker",
                    browser_role="admin",
                    socket_id=f"worker-{generation}",
                    worker_generation=generation,
                    is_tunnel=self._is_tunnel(ws),
                    visitor=self._attachment_data(ws).get("visitor"),
                )
            except Exception:
                with contextlib.suppress(Exception):
                    ws._ut_role = "worker"  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
                    ws._ut_worker_generation = generation  # type: ignore[attr-defined]  # ty:ignore[unresolved-attribute]
            self._tunnel_changed(old_worker, joining=True)
            self.worker_ws = ws
            self._worker_generation = generation
            self.store.save_worker_generation(self.worker_id, generation)
            self._forget_who_waits()
            if old_worker is not None and old_worker is not ws:
                with contextlib.suppress(Exception):
                    old_worker.close(WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON)
            return True

    async def activate_worker_socket(self, ws: CFWebSocket) -> bool:
        """Accept only the persisted current generation on open/message wakeups."""
        async with self.input_delivery_guard():
            generation = self._socket_worker_generation(ws)
            if not generation or generation != self._worker_generation:
                with contextlib.suppress(Exception):
                    if self._worker_generation is None:
                        ws.close(1008, "stale worker generation")
                    else:
                        ws.close(WORKER_REPLACED_CLOSE_CODE, WORKER_REPLACED_REASON)
                return False
            # A hibernation callback may wrap the same edge WebSocket in a new
            # Python proxy. The server-issued generation, not proxy identity,
            # determines whether it is the current worker.
            self.worker_ws = ws
            return True

    async def unregister_worker_socket(self, ws: CFWebSocket) -> bool:
        """Remove the active worker without crossing an owned delivery."""
        async with self.input_delivery_guard():
            generation = self._socket_worker_generation(ws)
            if not generation or generation != self._worker_generation:
                return False
            self._tunnel_changed(ws, joining=False)
            self.worker_ws = None
            self._worker_generation = None
            self.store.save_worker_generation(self.worker_id, None)
            return True

    async def remove_browser_socket(self, ws: CFWebSocket) -> bool:
        """Persist resumability and release browser ownership atomically.

        The potentially slow hijack-state broadcast is deliberately left to
        the caller after this method releases the delivery guard.
        """
        ws_id = self.ws_key(ws)
        self.turns.leave(ws_id)
        released = False
        async with self.input_delivery_guard():
            self._restore_browser_identity(ws)
            active = self.hijack.session
            owns_hijack = active is not None and self.browser_hijack_owner.get(ws_id) == active.hijack_id
            if owns_hijack:
                token = self.browser_resume_tokens.get(ws_id)
                if token:
                    self.store.mark_resume_hijack_owner(token, True)
                result = self.hijack.release(active.hijack_id)
                if result.ok:
                    self.clear_lease()
                    await self.push_worker_control("resume", owner="browser_disconnected", lease_s=0)
                    released = True
            self._set_browser_ownership_attachment(ws, None)
            self._remove_ws(ws)
        # It may have been the one that the worker was waiting for.
        await self._apply_flow_control()
        if not self.browser_sockets:
            # Something that repeats would keep the object awake for nobody.
            await end_shell(self)
        return released

    def _restore_state(self) -> None:
        saved_meta = self.store.load_session_meta(self.worker_id)
        if saved_meta is not None:
            self.meta = saved_meta
            self._meta_stored = True
        elif not is_described(self.meta):
            self.meta["display_name"] = self.worker_id
        invites = self.store.load_tunnel_invite_state(self.worker_id) or {}
        self._credentials_at = float(invites.get("_credentials_at") or 0.0)
        self._alarm_at = invites.get("_alarm_at")
        # A named, ad-hoc shell starts open. A newly created shell must
        # first learn its mode from the registry, which can lag creation.
        if is_a_shell(self.worker_id) and not is_generated_shell(self.worker_id):
            self.input_mode = "open"
        row = self.store.load_session(self.worker_id)
        if row is None:
            return
        deleted_at = row.get("deleted_at")
        # Durable Object SQL exposes NULL as Pyodide's JsNull proxy rather than
        # Python None.  Treat only real numeric timestamps as tombstones.
        if isinstance(deleted_at, (float, int)):
            self._deleted_at = float(deleted_at)
            # An earlier version left the session's data where it was.
            self.store.erase(self.worker_id, self._deleted_at)
            self.lifecycle_state = "deleted"
            return
        hijack_id = row.get("hijack_id")
        owner = row.get("owner")
        lease_expires_at = row.get("lease_expires_at")
        # The persisted value is wall-clock (see persist_lease), and monotonic in memory.
        if isinstance(hijack_id, str) and isinstance(owner, str) and isinstance(lease_expires_at, (float, int)):
            # Also one that ran out while the object slept: the worker still
            # waits for somebody to let it go on. Nobody holds such a lease.
            self.hijack._session = HijackSession(
                hijack_id=hijack_id,
                owner=owner,
                lease_expires_at=_wall_to_mono(float(lease_expires_at)),
                acquired_by=(str(row.get("acquired_by")) if isinstance(row.get("acquired_by"), str) else None),
            )
        worker_generation = row.get("worker_generation")
        if isinstance(worker_generation, str) and worker_generation:
            self._worker_generation = worker_generation
        snapshot = row.get("last_snapshot")
        if isinstance(snapshot, dict):
            self._typed_before = snapshot.pop("typed", None)
            self.last_snapshot = snapshot
        stored_mode = row.get("input_mode")
        if stored_mode in {"hijack", "open"}:
            self.input_mode = stored_mode

    def _record_runtime_activation(self) -> None:
        if self._runtime_activation_recorded or self.worker_id == "default":
            return
        witness = self.store.record_runtime_activation(self.worker_id, self._runtime_incarnation)
        self._runtime_activation_seq = int(witness["activation_seq"])
        self._runtime_activation_recorded = True

    # ------------------------------------------------------------------
    # Request helpers
    # ------------------------------------------------------------------

    async def request_json(self, request: Any) -> dict[str, Any]:
        """What a body says, which is nothing unless it is a JSON object and sent as one.

        Raises ``BodyTooLongError``, for one that is not read says something still.
        """
        # Require application/json so a CSRF "simple request" (text/plain or a form
        # encoding — both skip the CORS preflight) cannot deliver a parseable body.
        content_type = str(request.headers.get("Content-Type") or "").lower()
        if "application/json" not in content_type:
            logger.warning("request_json: rejected non-JSON content-type %r", content_type)
            return {}

        body = await read_text(request)
        if not body:
            return {}
        try:
            value = loads(body)
        except json.JSONDecodeError:
            return {}
        if not isinstance(value, dict):
            return {}
        return value

    def persist_lease(self, session: HijackSession | None) -> None:
        _persist_lease(self.store, self.worker_id, session, LeaseRecord)
        if session is not None:
            self.wake_at(cast("float", _mono_to_wall(session.lease_expires_at)))

    def clear_lease(self) -> None:
        _clear_lease(self.store, self.worker_id)

    async def end_expired_lease(self) -> bool:
        """End a lease that has run out, and let the worker go on. The guard is held.

        Whoever looks at the lease sees none then, but the worker waits until it
        is told. Whether there was one is the answer.
        """
        lease = self.hijack._session
        if lease is None or lease.lease_expires_at > time.monotonic():
            return False
        logger.info("releasing expired lease worker_id=%s owner=%s", self.worker_id, _owner_name(lease.owner))
        self.hijack.release(lease.hijack_id)
        self.clear_lease()
        with contextlib.suppress(Exception):
            await self.push_worker_control("resume", owner="lease_expired", lease_s=0)
        return True

    async def report_to_registry(self, *, connected: bool | None) -> bool:
        """Write to the registry where the session stands. @returns whether that is done.

        If not, the alarm does it.
        """
        async with self._entry_lock:
            if self._deleted_at is not None:
                return True
            if is_generated_shell(self.worker_id) and not is_described(self.meta):
                return False
            done = await update_kv_session(
                self.env,
                self.worker_id,
                connected=connected,
                hijacked=self.hijack.session is not None,
                input_mode=self.input_mode,
                recording_available=self.store.current_event_seq(self.worker_id) > 0,
                meta=self.meta,
                credentials_at=self._credentials_at,
            )
        if not done:
            self.report_later()
        return done

    def report_later(self) -> None:
        """Have the alarm write to the registry."""
        self.wake_at(time.time() + KV_REFRESH_S)

    # ------------------------------------------------------------------
    # Hijack state broadcast
    # ------------------------------------------------------------------

    async def send_hijack_state(self, ws: CFWebSocket) -> None:
        ws_id = self.ws_key(ws)
        session = self.hijack.session
        owner = None
        if session is not None:
            owner = "me" if self.browser_hijack_owner.get(ws_id) == session.hijack_id else "other"
        await self.send_ws(
            ws,
            {
                "type": "hijack_state",
                "hijacked": session is not None,
                "owner": owner,
                "lease_expires_at": (_mono_to_wall(session.lease_expires_at) if session is not None else None),
                "input_mode": self.input_mode,
                "ts": time.time(),
            },
        )

    async def broadcast_hijack_state(self) -> None:
        failed: list[CFWebSocket] = []
        for ws in list(self.browser_sockets.values()):
            try:
                await self.send_hijack_state(ws)
            except Exception:
                failed.append(ws)
        for ws in failed:
            await self.remove_browser_socket(ws)

    # ------------------------------------------------------------------
    # Worker I/O
    # ------------------------------------------------------------------

    async def _send_worker_frame(self, payload: dict[str, object]) -> bool:
        """Send to the current worker with a hard deadline.

        A timed-out or failed socket is detached only if it is still current;
        a concurrently installed replacement is never cleared by the old
        socket's failure.
        """
        worker = self.worker_ws
        if worker is None:
            return False
        try:
            await asyncio.wait_for(self.send_ws(worker, payload), timeout=_WORKER_SEND_TIMEOUT_S)
        except Exception as exc:
            logger.warning("worker send failed worker_id=%s: %s", self.worker_id, exc)
            if self.worker_ws is worker:
                self.worker_ws = None
            with contextlib.suppress(Exception):
                worker.close(1011, "worker send failed")
            return False
        return True

    async def push_worker_control(self, action: str, *, owner: str, lease_s: int) -> bool:
        if self._ushell is not None:
            return await self._ushell.control(action)
        return await self._send_worker_frame(
            {
                "type": "control",
                "action": action,
                "owner": _owner_name(owner),
                "lease_s": lease_s,
                "ts": time.time(),
            },
        )

    async def push_worker_input(self, data: str) -> bool:
        if self._ushell is not None:
            return await self._ushell.type(data)
        return await self._send_worker_frame({"type": "input", "data": data, "ts": time.time()})

    async def catch_up_shell(self) -> None:
        """Have the shell say what it has to after another runtime ended."""
        if self._ushell is not None:
            await self._ushell.catch_up()

    def _all_live_sockets(self) -> list[Any]:
        """Enumerate all live WebSockets, resilient to CF hibernation.

        After CF hibernation, in-memory dicts are reset, so ``ctx.getWebSockets()``
        is the source of truth. In local pywrangler dev it returns ``[]`` (no
        hibernation state) or is unavailable — fall back to the in-memory
        ``browser_sockets`` dict in that case. Sockets that are closing stay
        listed for a while, and nothing can be sent on them any more.
        """
        try:
            all_ws = list(self.ctx.getWebSockets())
        except Exception:
            all_ws = []
        if not all_ws:
            all_ws = list(self.browser_sockets.values())
        return [ws for ws in all_ws if getattr(ws, "readyState", _OPEN) == _OPEN]

    async def broadcast_to_browsers(self, payload: dict[str, Any], only: set[str] | None = None) -> None:
        """Send a frame to every browser, or to those with the keys in ``only``."""
        # Who gets output again needs the screen first, to which this is added.
        await self._apply_flow_control()
        all_ws = self._all_live_sockets()
        frame_type = str(payload.get("type") or "")
        failed: list[CFWebSocket] = []
        for ws in all_ws:
            if self._socket_role(ws) != "browser" or (frame_type == "presence_leave" and self._only_watches(ws)):
                continue
            ws_id = self.ws_key(ws)
            if only is not None and ws_id not in only:
                continue
            # Tier B: drop high-volume term frames to a congested viewer so one slow
            # viewer can't stall the producer for everyone. It is resynced with a
            # fresh snapshot once it drains below low-water (see _apply_flow_control).
            if frame_type == "term" and self._flow.is_congested(ws_id):
                continue
            # One that has fallen silent is not congested, and there is no more
            # room for what it does not read. A screen comes once it reads again.
            now = time.monotonic()
            if self._flow.is_lost(ws_id, now):
                self.hang_up(ws, READS_TOO_SLOWLY)
                continue
            if frame_type in {"term", "snapshot"} and self._flow.misses(ws_id, now):
                continue
            try:
                encoded = (
                    encode_terminal_data(str(payload.get("data", "")))
                    if frame_type in {"input", "term"}
                    else encode_control_frame(payload)
                )
                msg_len = _utf8_len(encoded)
                if self._queue_bytes + msg_len > self.max_buffer_bytes:
                    logger.warning(
                        "cloudflare_runtime_buffer_full id=%s queue=%d msg=%d",
                        self.worker_id,
                        self._queue_bytes,
                        msg_len,
                    )
                    with tracer.start_as_current_span(
                        "uterm.buffer.full",
                        attributes={"worker_id": self.worker_id, "queue_bytes": self._queue_bytes, "msg_len": msg_len},
                    ):
                        pass
                    continue
                self._queue_bytes += msg_len
                try:
                    await self.send_ws(ws, payload)
                    # Record bytes sent for ACK-driven backpressure (Tier A).
                    self._flow.on_sent(ws_id, msg_len)
                finally:
                    # Always release the reservation, even if send_ws raises —
                    # otherwise a transient send failure leaks _queue_bytes
                    # upward until every future broadcast trips the buffer-full
                    # guard and is dropped.
                    self._queue_bytes = max(0, self._queue_bytes - msg_len)
            except Exception:
                failed.append(ws)
        for ws in failed:
            # Later: the guard that this waits for may be held for this output.
            task = asyncio.create_task(self._let_go(ws))
            self._leaving.add(task)
            task.add_done_callback(self._leaving.discard)
        await self._apply_flow_control()

    async def _let_go(self, ws: CFWebSocket) -> None:
        if await self.remove_browser_socket(ws):
            await self.broadcast_hijack_state()

    async def _apply_flow_control(self) -> None:
        """Emit a producer pause/resume hint and resync any recovered viewers."""
        action = self._flow.decide(time.monotonic())
        if action is not None:
            await self._signal_worker_flow(action)
        if self._flow.paused and self._flow_watch is None:
            self._flow_watch = asyncio.create_task(self._watch_paused_flow())
            self._flow_watch.add_done_callback(lambda _done: setattr(self, "_flow_watch", None))
        # Tier B: a viewer that had term frames dropped while congested has a
        # stale screen. It gets what is known of the present one, which for a
        # tunnel is all there is, and the worker is asked for a fresh one.
        recovered = self._flow.take_recovered()
        if not recovered:
            return
        if self.last_snapshot is not None:
            for ws in self._all_live_sockets():
                if self.ws_key(ws) in recovered:
                    with contextlib.suppress(Exception):
                        await self.send_ws(ws, self.last_snapshot)
        await self.request_screen_for(recovered)

    async def _watch_paused_flow(self) -> None:
        """Look again while the producer is paused: it prints nothing then, and who fell silent says nothing."""
        while self._flow.paused:
            await asyncio.sleep(self._flow.ack_grace_s)
            await self._apply_flow_control()

    async def request_snapshot(self) -> None:
        """Ask the producer for a fresh full-screen snapshot.

        The screen of the object's own shell is known here, and is broadcast
        (idempotent repaint). An external worker replies asynchronously over its
        WS → broadcast_worker_frame.
        """
        if self._ushell is not None:
            await self._ushell.repaint()
            return
        await self._send_worker_frame({"type": "snapshot_req", "req_id": str(uuid.uuid4()), "ts": time.time()})

    async def request_screen_for(self, browsers: set[str]) -> None:
        """Have the worker's present screen shown to these browsers, and to nobody else.

        What is stored is the last snapshot, and a worker that sends its output only
        may not have sent one for hours. The answer is told by the id of its question;
        a worker that does not send that back answers everybody. Many who join at once
        are one question: the answer comes after them in what the worker sends.

        The object's own shell puts its screen away with each output, and a tunnel's
        agent answers nothing, so that what is known of theirs is all there is.
        """
        if self._ushell is not None or self.worker_ws is None or self._is_tunnel(self.worker_ws):
            return
        # Whoever left meanwhile is forgotten here, for a worker may never answer.
        self._awaiting_screen = {self.ws_key(ws) for ws in self._all_live_sockets()} & (
            self._awaiting_screen | browsers
        )
        now = time.monotonic()
        if self._screen_asked_at is not None and now - self._screen_asked_at < SCREEN_QUESTION_LOST_S:
            return
        self._screen_asked_at = now
        await self._send_worker_frame(
            {"type": "snapshot_req", "req_id": f"{SCREEN_QUESTION_PREFIX}{uuid.uuid4()}", "ts": time.time()}
        )

    async def take_screen(self, frame: dict[str, Any]) -> bool:
        """Take a snapshot of the worker. @returns whether it is one for everybody.

        One that was asked for somebody is shown to those who wait for one. It is not
        put away and is no event: nobody else may notice, least of all the holder of
        a hijack, who may be waiting for a certain screen.
        """
        req_id = frame.pop("req_id", None)
        if not isinstance(req_id, str) or not req_id.startswith(SCREEN_QUESTION_PREFIX):
            self.last_snapshot = dict(frame)
            self.store.save_snapshot(self.worker_id, self.last_snapshot)
            return True
        waiting = self._awaiting_screen
        self._forget_who_waits()
        if waiting:
            await self.broadcast_to_browsers(frame, waiting)
        return False

    def _forget_who_waits(self) -> None:
        """There is no question out any more."""
        self._awaiting_screen = set()
        self._screen_asked_at = None

    async def request_analysis(self) -> bool:
        """Ask the producer what it makes of the screen. @returns whether there is one that was asked."""
        if self._ushell is not None:
            await self._ushell.analyze()
            return True
        return await self._send_worker_frame({"type": "analyze_req", "req_id": str(uuid.uuid4()), "ts": time.time()})

    async def tell_worker_flow(self) -> None:
        """Tell a worker that arrives whether to wait: what it was told before may hold no longer."""
        await self._signal_worker_flow(_FLOW_PAUSE if self._flow.paused else _FLOW_RESUME)

    async def _signal_worker_flow(self, action: str) -> None:
        """Send a Tier-A flow-control hint to the producer.

        Uses ``flow_pause``/``flow_resume`` — distinct from hijack pause/resume so
        the two never interfere. Told to the object's own shell if one runs,
        otherwise to the external worker WS.
        """
        control = "flow_pause" if action == _FLOW_PAUSE else "flow_resume"
        if self._ushell is not None:
            await self._ushell.control(control)
            return
        await self._send_worker_frame({"type": "control", "action": control, "ts": time.time()})

    async def note_browser_ack(self, ws_id: str, acked_bytes: int) -> None:
        """Record a browser's cumulative-bytes ACK and re-evaluate backpressure."""
        self._flow.on_ack(ws_id, acked_bytes, time.monotonic())
        await self._apply_flow_control()

    def _spawn_webhook_delivery(self, event: dict[str, Any]) -> None:
        """Deliver matching webhooks OFF the broadcast critical path.

        ``fire_webhooks`` awaits ``fetch`` inline; doing that here would stall the
        single-threaded DO event loop — and thus the entire PTY stream for this
        session — whenever a webhook URL is slow or blackholed. Instead we run
        delivery as a tracked background task. The set both keeps the task from
        being garbage-collected mid-flight and bounds how many can pile up: over
        ``_MAX_INFLIGHT_WEBHOOKS`` new deliveries are dropped rather than allowed
        to grow without bound under a high-throughput stream.
        """
        webhooks = self.store.load_webhooks(self.worker_id)
        if not webhooks:
            return  # common case — nothing configured, don't schedule a task
        if len(self._webhook_tasks) >= _MAX_INFLIGHT_WEBHOOKS:
            logger.warning(
                "webhook delivery backlog full (%d) — dropping delivery for event %s",
                _MAX_INFLIGHT_WEBHOOKS,
                event.get("type"),
            )
            return
        task = asyncio.create_task(fire_webhooks(cast("RuntimeProtocol", self), event, _webhooks=webhooks))
        self._webhook_tasks.add(task)
        task.add_done_callback(self._webhook_tasks.discard)

    async def broadcast_worker_frame(self, payload: dict[str, Any]) -> None:
        event = self.store.append_event(self.worker_id, str(payload.get("type") or "event"), payload)
        await self.broadcast_to_browsers(payload)
        self._spawn_webhook_delivery(event)

        text_payload: str | None = None
        frame_type = str(payload.get("type") or "")
        if frame_type == "term":
            text_payload = str(payload.get("data") or "")
        elif frame_type == "snapshot":
            screen = payload.get("screen")
            text_payload = str(screen) if screen is not None else ""
            self.last_snapshot = payload
        elif frame_type == "worker_connected":
            text_payload = "\r\n[worker connected]\r\n"
        elif frame_type == "worker_disconnected":
            text_payload = "\r\n[worker disconnected]\r\n"

        if text_payload is None:
            return

        for ws_id, ws in list(self.raw_sockets.items()):
            try:
                await self._send_text(ws, text_payload)
            except Exception:
                self.raw_sockets.pop(ws_id, None)
