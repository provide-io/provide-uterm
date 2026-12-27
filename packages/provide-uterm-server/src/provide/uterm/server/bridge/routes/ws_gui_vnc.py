#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Human VNC WebSocket relay route for the hijack hub.

Registers::

    WS /worker/{worker_id}/hijack/{hijack_id}/gui/vnc?target_id=…

Authz: an authenticated principal of role operator or admin, a live REST hijack
session, ``acquired_by`` principal bind, and what ``POST gui/attach`` asks: the
capability ``graphical.session.attach``, and ``session.control.hijack`` on the
session, by who the caller is or by a control link. A lease does not stand for
them, for it outlives the right that it was taken by. Browser→upstream RFB input is gated by the same lease and by
:func:`provide.uterm.bridge.policy.can_inject`, for each key, click and paste:
whoever's lease has ended goes on watching.

Without an upstream duplex factory (RFB dial not wired), the socket is
accepted then closed with 1013 ``upstream unavailable`` after a successful
authz path — so unit tests can assert the gate without a real VNC backend.
"""

from __future__ import annotations

import asyncio
import socket
import threading
import time
from collections.abc import Awaitable, Callable
from contextlib import suppress
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, BinaryIO, cast

try:
    from fastapi import APIRouter, Path, Query, WebSocket, WebSocketDisconnect
except ImportError as _e:  # pragma: no cover
    raise ImportError("fastapi is required for hijack routes: pip install 'provide-uterm[websocket]'") from _e

from provide.telemetry import get_logger
from provide.uterm.bridge.policy import can_inject
from provide.uterm.identity import identity_of
from provide.uterm.server.bridge.routes.rest_gui import CAP_DRIVE, has_attach_capability
from provide.uterm.vnc import DEFAULT_UPDATE_DRIVE_INTERVAL_S, run_human_relay_streams

if TYPE_CHECKING:
    from provide.uterm.server.authorization import AuthorizationService
    from provide.uterm.server.bridge.hub import TermHub
    from provide.uterm.server.registry import SessionRegistry

logger = get_logger(__name__)

# Close codes: 1008 policy; 1013 try-again / upstream unavailable (RFC 6455).
_CLOSE_POLICY = 1008
_CLOSE_UPSTREAM = 1013
_CLOSE_NORMAL = 1000

# (worker_id, target_id | None, caller's tenant_id | None)
#   -> (upstream_r, upstream_w) or None if unavailable to that tenant.
UpstreamDuplexFactory = Callable[[str, str | None, str | None], Awaitable[tuple[BinaryIO, BinaryIO] | None]]

# RFB client messages (RFC 6143, 7.5): the type, and how long one is.
_KEY_EVENT, _KEY_EVENT_LEN = 4, 8
_POINTER_EVENT, _POINTER_EVENT_LEN = 5, 6
# How long a key may stay down after the lease of whoever held it has ended.
_LET_GO_WITHIN_S = 0.1

_ROLE_RANK = {"viewer": 0, "operator": 1, "admin": 2}


@dataclass(frozen=True, slots=True)
class VncRelayAuth:
    """Resolved principal + lease context for a human VNC relay."""

    session_id: str
    lease_id: str
    principal_id: str
    principal_role: str


def principal_role_name(principal: Any) -> str:
    """Best (highest-rank) known role on *principal*, defaulting to viewer."""
    roles = getattr(principal, "roles", None) or frozenset()
    best = "viewer"
    best_rank = -1
    for role in roles:
        r = str(role).strip().lower()
        rank = _ROLE_RANK.get(r, -1)
        if rank > best_rank:
            best = r
            best_rank = rank
    return best


def principal_subject_id(principal: Any) -> str | None:
    """``subject_id`` string, or ``None`` when unauthenticated/missing."""
    subject = getattr(principal, "subject_id", None)
    return str(subject) if subject is not None else None


def check_vnc_relay_authz(
    *,
    principal: Any,
    hijack_session: Any | None,
    hijack_id: str,
    may_attach: bool,
) -> VncRelayAuth | str:
    """Return :class:`VncRelayAuth` on success, else a stable denial reason string.

    *may_attach* is the answer of :func:`_may_attach`.
    Pure helper for unit tests — no WebSocket / hub side effects.
    """
    if principal is None:
        return "authentication required"
    role = principal_role_name(principal)
    if _ROLE_RANK.get(role, -1) < _ROLE_RANK["operator"]:
        return "insufficient privileges"
    if hijack_session is None:
        return "invalid or expired hijack session"
    subject = principal_subject_id(principal)
    acquired_by = getattr(hijack_session, "acquired_by", None)
    if acquired_by is not None and identity_of(principal) != acquired_by:
        return "hijack lease not owned by caller"
    if not may_attach:
        return "insufficient privileges"
    return VncRelayAuth(
        session_id=str(getattr(hijack_session, "hijack_id", hijack_id) or hijack_id),
        lease_id=str(getattr(hijack_session, "hijack_id", hijack_id) or hijack_id),
        principal_id=subject or "",
        principal_role=role,
    )


async def _may_attach(websocket: WebSocket, principal: Any, worker_id: str) -> bool:
    """Whether ``POST gui/attach`` would let *principal* through to a console for the session."""
    state = websocket.app.state
    try:
        if not await has_attach_capability(websocket, principal):
            return False
        session = await cast("SessionRegistry", state.uterm_registry).get_definition(worker_id)
        authz = cast("AuthorizationService", state.uterm_authz)
        return session is not None and await authz.can_drive_session(principal, session, CAP_DRIVE)
    except Exception as exc:
        # A policy that cannot answer has not said yes.
        logger.warning("gui_vnc_authz_error worker_id=%s error=%s", worker_id, type(exc).__name__)
        return False


def _may_inject(hub: TermHub, worker_id: str, auth: VncRelayAuth) -> bool:
    """Whether one more key, click or paste goes through: the role is right and the lease is still held.

    Asked for each of them, on the relay's thread. It only reads, so it does not
    wait for the hub's lock, which belongs to the event loop.
    """
    st = hub.registry.get(worker_id)
    lease = st.hijack_session if st is not None else None
    if lease is None or lease.hijack_id != auth.lease_id or lease.lease_expires_at <= time.monotonic():
        return False
    return can_inject(auth.session_id, auth.lease_id, auth.principal_role) is None


class _HeldDown:
    """The way to the VNC server, which remembers what went through as pressed and not as let go.

    Whoever held a key when the lease ended cannot let it go any more, and the
    next one would type with it. So the relay does it.
    """

    def __init__(self, upstream: BinaryIO) -> None:
        self._upstream = upstream
        self._lock = threading.Lock()
        self._keys: dict[bytes, None] = {}
        self._pointer: bytes | None = None

    def write(self, data: bytes) -> int:
        """Pass on a message of a client, which comes whole."""
        with self._lock:
            written = self._upstream.write(data)
            if len(data) == _KEY_EVENT_LEN and data[0] == _KEY_EVENT:
                key = data[4:]
                if data[1]:
                    self._keys[key] = None
                else:
                    self._keys.pop(key, None)
            elif len(data) == _POINTER_EVENT_LEN and data[0] == _POINTER_EVENT:
                self._pointer = data[2:] if data[1] else None
            return written

    def flush(self) -> None:
        self._upstream.flush()

    def fileno(self) -> int:
        """For the relay, which tells the console by it that nothing more comes."""
        return self._upstream.fileno()

    def anything(self) -> bool:
        return bool(self._keys) or self._pointer is not None

    def let_go(self) -> None:
        """Release it all, the last key first and the buttons where the pointer is."""
        with self._lock:
            releases = [bytes([_KEY_EVENT, 0, 0, 0]) + key for key in reversed(self._keys)]
            if self._pointer is not None:
                releases.append(bytes([_POINTER_EVENT, 0]) + self._pointer)
            self._keys.clear()
            self._pointer = None
            # A console that is gone has let go of everything.
            with suppress(OSError, ValueError):
                for release in releases:
                    self._upstream.write(release)


def _close_quietly(obj: Any) -> None:
    # obj can be None: relay_r/relay_w stay None if setblocking/makefile raises
    # before they are assigned, so the non-callable branch is genuinely reached.
    close = getattr(obj, "close", None)
    if callable(close):
        with suppress(OSError):
            close()


def _shutdown_quietly(sock: socket.socket, *ways: int) -> None:
    # Each way for itself: macOS refuses to shut down both of a socket that has
    # been shut down in one, and whoever waits for it would wait on.
    for way in ways or (socket.SHUT_RD, socket.SHUT_WR):
        with suppress(OSError):
            sock.shutdown(way)


async def _close_ws(websocket: WebSocket, *, code: int, reason: str) -> None:
    with suppress(Exception):
        await websocket.close(code=code, reason=reason[:120])


def register_gui_vnc_ws_routes(
    hub: TermHub,
    router: APIRouter,
    *,
    upstream_factory: UpstreamDuplexFactory | None = None,
) -> None:
    """Attach the human VNC WebSocket relay to *router*.

    *upstream_factory* may also be set later as ``hub.vnc_upstream_factory``
    (callable with the same signature). When neither is available the route
    still authenticates then closes with 1013.
    """

    @router.websocket("/worker/{worker_id}/hijack/{hijack_id}/gui/vnc")
    async def ws_gui_vnc(
        websocket: WebSocket,
        worker_id: str = Path(pattern=r"^[\w\-]+$"),
        hijack_id: str = Path(pattern=r"^[0-9a-f\-]{1,64}$"),
        target_id: str | None = Query(default=None),
    ) -> None:
        # Accept first so close codes reach the client (same pattern as worker WS auth).
        await websocket.accept()

        principal = getattr(getattr(websocket, "state", None), "uterm_principal", None)
        # The lease is looked up last: a policy service may take its time, and
        # the session must not end unseen in between.
        may_attach = await _may_attach(websocket, principal, worker_id)
        hs = await hub.get_rest_session(worker_id, hijack_id)
        auth = check_vnc_relay_authz(principal=principal, hijack_session=hs, hijack_id=hijack_id, may_attach=may_attach)
        if isinstance(auth, str):
            logger.info(
                "gui_vnc_denied worker_id=%s hijack_id=%s reason=%s",
                worker_id,
                hijack_id,
                auth,
            )
            await _close_ws(websocket, code=_CLOSE_POLICY, reason=auth)
            return

        ended = asyncio.Event()
        with hub.registry.until_session_ends(worker_id, ended.set):
            factory = upstream_factory
            if factory is None:
                factory = getattr(hub, "vnc_upstream_factory", None)
            streams: tuple[BinaryIO, BinaryIO] | None = None
            if callable(factory):
                try:
                    streams = await factory(worker_id, target_id, getattr(principal, "tenant_id", None))
                except Exception as exc:
                    logger.warning(
                        "gui_vnc_upstream_factory_error worker_id=%s target_id=%s error=%s",
                        worker_id,
                        target_id,
                        type(exc).__name__,
                    )
                    streams = None

            if streams is None:
                logger.info(
                    "gui_vnc_upstream_unavailable worker_id=%s hijack_id=%s target_id=%s",
                    worker_id,
                    hijack_id,
                    target_id,
                )
                await _close_ws(websocket, code=_CLOSE_UPSTREAM, reason="upstream unavailable")
                return

            upstream_r, upstream_w = streams
            await _run_ws_relay(
                websocket,
                upstream_r=upstream_r,
                upstream_w=upstream_w,
                auth=auth,
                worker_id=worker_id,
                may_inject=lambda: _may_inject(hub, worker_id, auth),
                ended=ended,
            )


async def _run_ws_relay(
    websocket: WebSocket,
    *,
    upstream_r: BinaryIO,
    upstream_w: BinaryIO,
    auth: VncRelayAuth,
    worker_id: str,
    may_inject: Callable[[], bool],
    ended: asyncio.Event,
) -> None:
    """Bridge *websocket* ↔ upstream via :func:`run_human_relay_streams`, until *ended* at the latest."""
    browser_sock, relay_sock = socket.socketpair()
    held_down = _HeldDown(upstream_w)
    relay_r: BinaryIO | None = None
    relay_w: BinaryIO | None = None
    try:
        browser_sock.setblocking(False)
        # Unbuffered: RFB banners must cross the socketpair without waiting for
        # a full stdio buffer or peer EOF (live VNC leaves the TCP session open).
        # socket.makefile has no closefd=; sockets closed in finally below.
        # SocketIO satisfies the binary-stream protocol; cast to the declared type.
        relay_r = cast("BinaryIO", relay_sock.makefile("rb", buffering=0))
        relay_w = cast("BinaryIO", relay_sock.makefile("wb", buffering=0))

        relay_done = threading.Event()
        relay_error: list[BaseException] = []

        def _on_upstream_eof() -> None:
            # Upstream (VNC server) closed: half-close the relay socket so the
            # browser-facing _relay_to_ws pump sees EOF and the endpoint tears
            # the whole relay down, instead of hanging on an idle browser.
            _shutdown_quietly(relay_sock, socket.SHUT_WR)

        def _run_relay() -> None:
            try:
                br, bw = relay_r, relay_w
                if br is None or bw is None:  # pragma: no cover — set before thread start
                    return
                run_human_relay_streams(
                    br,
                    bw,
                    upstream_r,
                    cast("BinaryIO", held_down),
                    can_inject=lambda *_who: may_inject(),
                    session_id=auth.session_id,
                    lease_id=auth.lease_id,
                    principal_id=auth.principal_id,
                    principal_role=auth.principal_role,
                    on_upstream_eof=_on_upstream_eof,
                    on_client_gone=held_down.let_go,
                    # Drive periodic framebuffer-update requests upstream: noVNC
                    # sends one full request then goes silent, so without this the
                    # mirror freezes on frame 1 against a request-driven RFB server.
                    drive_update_interval_s=DEFAULT_UPDATE_DRIVE_INTERVAL_S,
                )
            except BaseException as exc:
                relay_error.append(exc)
            finally:
                relay_done.set()
                _shutdown_quietly(relay_sock)

        thr = threading.Thread(target=_run_relay, name="gui-vnc-relay", daemon=True)
        thr.start()

        loop = asyncio.get_running_loop()

        # The two byte-pump loops below run as separate tasks; whichever finishes
        # first cancels the other (see the asyncio.wait below). The caught
        # socket/WS error exit paths fire on a real peer disconnect but not under
        # the unit harness (a test-client close raises CancelledError, not the
        # caught set), so those except lines are excluded from the line gate
        # rather than faked; the upstream-EOF break is exercised directly.
        async def _ws_to_relay() -> None:
            try:
                while True:
                    message = await websocket.receive()
                    if message.get("type") == "websocket.disconnect":
                        break
                    data = message.get("bytes")
                    if data is None:
                        text = message.get("text")
                        if text is None:  # pragma: no cover - frames carry bytes or text
                            continue
                        try:
                            data = text.encode("latin-1")
                        except UnicodeEncodeError:
                            # RFB is a binary protocol; a text frame with a code
                            # point > 255 cannot map to bytes without corruption.
                            # Drop it rather than forward a silently-mangled
                            # (errors='replace') payload that desyncs upstream.
                            logger.warning("gui_vnc_text_frame_undecodable worker_id=%s", worker_id)
                            continue
                    if not data:
                        continue
                    await loop.sock_sendall(browser_sock, data)
            except (WebSocketDisconnect, ConnectionError, OSError):  # pragma: no cover - live relay exit
                return
            finally:
                _shutdown_quietly(browser_sock, socket.SHUT_WR)

        async def _relay_to_ws() -> None:
            try:
                while True:
                    chunk = await loop.sock_recv(browser_sock, 65_536)
                    if not chunk:
                        break
                    await websocket.send_bytes(chunk)
            except (WebSocketDisconnect, ConnectionError, OSError):  # pragma: no cover - live relay exit
                return

        async def _let_go_with_the_lease() -> None:
            while True:
                await asyncio.sleep(_LET_GO_WITHIN_S)
                if held_down.anything() and not may_inject():
                    # Off the loop: the console may be slow to take it.
                    await asyncio.to_thread(held_down.let_go)

        let_go_task = asyncio.ensure_future(_let_go_with_the_lease())
        ended_task = asyncio.ensure_future(ended.wait())
        ws_task = asyncio.ensure_future(_ws_to_relay())
        relay_task = asyncio.ensure_future(_relay_to_ws())
        try:
            # Whichever pump finishes first (browser disconnect, upstream EOF, or a
            # caught IO error) ends the relay, and so does the end of the session.
            # Without the teardown below an upstream EOF while the browser sits
            # idle would leave _ws_to_relay blocked in websocket.receive()
            # forever, hanging the coroutine and leaking the socketpair until
            # the browser eventually disconnects.
            await asyncio.wait({ws_task, relay_task, ended_task}, return_when=asyncio.FIRST_COMPLETED)
        finally:
            # Unblock the still-waiting pump WITHOUT cancelling it: shutting
            # browser_sock makes _relay_to_ws's sock_recv return EOF, and closing
            # the websocket makes _ws_to_relay's receive() return a disconnect.
            # Cancelling a task parked in starlette's receive() instead would
            # corrupt the ASGI receive stream and cancel the whole endpoint.
            _shutdown_quietly(browser_sock)
            await _close_ws(websocket, code=_CLOSE_NORMAL, reason="session ended" if ended.is_set() else "eof")
            let_go_task.cancel()
            ended_task.cancel()
            # Not the two just cancelled: if this endpoint is cancelled as well, a
            # gather that ends with one of them raises that one's cancellation
            # and not its own, which whoever cancelled it does not recognise.
            await asyncio.gather(ws_task, relay_task, return_exceptions=True)
            # Off the loop: whatever the console does, the server goes on.
            await asyncio.to_thread(relay_done.wait, 5.0)
            await asyncio.to_thread(thr.join, 2.0)
            if relay_error:
                logger.warning("gui_vnc_relay_error worker_id=%s error=%s", worker_id, type(relay_error[0]).__name__)
    finally:
        _close_quietly(browser_sock)
        _close_quietly(relay_sock)
        _close_quietly(relay_r)
        _close_quietly(relay_w)
        _close_quietly(upstream_r)
        _close_quietly(upstream_w)
