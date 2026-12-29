#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""WebSocket lifecycle handlers for SessionRuntime.

Provides ``webSocketMessage``, ``webSocketClose`` and ``webSocketError``, which
workerd calls on a Durable Object that may sleep behind its sockets, and what it
calls nothing for: ``join`` for a socket that arrives, and ``recall_sockets`` for
the ones that are there when the object wakes.
"""

from __future__ import annotations

import contextlib
import secrets
import time
from typing import TYPE_CHECKING, Any, cast

from provide.telemetry import get_logger
from provide.uterm.cloudflare.api._tunnel_text import end_of_all, show
from provide.uterm.cloudflare.auth.resume_token import resume_token_for
from provide.uterm.cloudflare.auth.visitor import NOBODY

from .withdrawal import visitor_text

if TYPE_CHECKING:
    from provide.uterm.cloudflare.api._hello import hello_frame
    from provide.uterm.cloudflare.api.ws_routes import handle_socket_message
    from provide.uterm.cloudflare.auth.visitor import Visitor
    from provide.uterm.cloudflare.cf_types import CFWebSocket
    from provide.uterm.cloudflare.contracts import RuntimeProtocol
    from provide.uterm.cloudflare.do.ushell import open_shell, recall_shell
else:
    try:
        from provide.uterm.cloudflare.api._hello import hello_frame
        from provide.uterm.cloudflare.api.ws_routes import handle_socket_message
        from provide.uterm.cloudflare.cf_types import CFWebSocket
        from provide.uterm.cloudflare.do.ushell import open_shell, recall_shell
    except Exception:  # pragma: no cover
        from api._hello import hello_frame  # type: ignore[import-not-found,no-redef]
        from api.ws_routes import handle_socket_message  # type: ignore[import-not-found,no-redef]
        from cf_types import CFWebSocket  # type: ignore[import-not-found,no-redef]  # noqa: TC002
        from do.ushell import open_shell, recall_shell  # type: ignore[import-not-found,no-redef]

logger = get_logger(__name__)

_NORMAL_CLOSURE = 1000
_OPEN = 1
# These say that there was no code, a broken connection or a failed TLS
# handshake. RFC 6455 reserves them for that, and none may be sent.
_UNSENDABLE_CODES = frozenset({1005, 1006, 1015})


def _plain(message: Any) -> str | bytes:
    """A message as Python knows it. Pyodide hands over a proxy of a binary one."""
    if hasattr(message, "to_py"):
        message = message.to_py()
    elif hasattr(message, "to_bytes"):
        message = message.to_bytes()
    return bytes(message) if isinstance(message, (bytes, bytearray, memoryview)) else str(message)


class _LifecycleMixin:
    """Mixin providing Durable Object WebSocket lifecycle handlers for SessionRuntime."""

    if TYPE_CHECKING:
        worker_ws: CFWebSocket | None
        _deleted_at: float | None
        ws_key: Any
        _socket_role: Any
        _register_socket: Any
        broadcast_worker_frame: Any
        worker_id: str
        env: Any
        meta: dict[str, Any]
        last_snapshot: dict[str, Any] | None
        _send_text: Any
        config: Any
        store: Any
        browser_resume_tokens: dict[str, str]
        send_ws: Any
        _maybe_send_presence_sync: Any
        _meets_people: Any
        _ensure_entry: Any
        send_hijack_state: Any
        _ushell: Any
        catch_up_shell: Any
        lifecycle_state: str
        _socket_worker_id: Any
        _restore_worker_id_from_socket: Any
        _record_runtime_activation: Any
        _remove_ws: Any
        broadcast_to_browsers: Any
        push_worker_input: Any
        input_delivery_guard: Any
        register_worker_socket: Any
        activate_worker_socket: Any
        _restore_browser_identity: Any
        _serialize_socket_attachment: Any
        _socket_worker_generation: Any
        _worker_generation: str | None
        _all_live_sockets: Any
        report_to_registry: Any
        wake_for: Any
        _ended_sockets: set[str]
        unregister_worker_socket: Any
        remove_browser_socket: Any
        broadcast_hijack_state: Any
        tell_worker_flow: Any
        request_snapshot: Any
        request_screen_for: Any

    async def join(
        self,
        ws: CFWebSocket,
        role: str,
        browser_role: str,
        visitor: Visitor = NOBODY,
        *,
        is_tunnel: bool = False,
        only_watches: bool = False,
    ) -> bool:
        """Take in a socket that was just accepted, and tell it and everybody else.

        All of that is done before the upgrade is answered: workerd calls
        nothing when a socket of an object opens. The answer is whether the
        socket was taken in, which a worker is not when the session is hijacked
        and it cannot be told so. A browser *only_watches* a public session that
        is of another tenant than its person. By what the *visitor* came with
        they are judged again.
        """
        self.wake_for(visitor)
        if role == "worker":
            return await self._join_worker(ws, browser_role, visitor, is_tunnel=is_tunnel)
        token = resume_token_for(visitor) if role == "browser" and self.config.resume_enabled else None
        self._attach(ws, role, browser_role, token, visitor, only_watches=only_watches)
        if role == "raw":
            self._register_socket(ws, role)
            screen = (self.last_snapshot or {}).get("screen")
            if isinstance(screen, str):
                await self._send_text(ws, screen)
            return True

        self._restore_browser_identity(ws)
        starts = open_shell(self)
        if token is not None:
            self.store.create_resume_token(token, self.worker_id, browser_role, self.config.resume_ttl_s)
            self.browser_resume_tokens[self.ws_key(ws)] = token
        try:
            await self.send_ws(
                ws, hello_frame(cast("RuntimeProtocol", self), browser_role, token, presence=self._meets_people(ws))
            )
            await self._maybe_send_presence_sync(ws)
            await self.send_hijack_state(ws)
            if self.last_snapshot is not None:
                await self.send_ws(ws, self.last_snapshot)
            # That one may be old, and there may be none.
            await self.request_screen_for({self.ws_key(ws)})
        except Exception as exc:
            # It left again already. The socket's close is what lets it go.
            logger.warning("browser not greeted worker_id=%s: %s", self.worker_id, type(exc).__name__)
        if starts is not None:
            await starts.start()
        return True

    async def _join_worker(self, ws: CFWebSocket, browser_role: str, visitor: Visitor, *, is_tunnel: bool) -> bool:
        self._attach(ws, "worker", browser_role, None, visitor, is_tunnel=is_tunnel)
        if not await self.register_worker_socket(ws):
            return False
        self.lifecycle_state = "running"
        await self.tell_worker_flow()
        await self.broadcast_worker_frame({"type": "worker_connected", "worker_id": self.worker_id, "ts": time.time()})
        if not is_tunnel:
            await self.request_snapshot()
        await self.report_to_registry(connected=True)
        return True

    def _attach(
        self,
        ws: Any,
        role: str,
        browser_role: str,
        resume_token: str | None,
        visitor: Visitor,
        *,
        is_tunnel: bool = False,
        only_watches: bool = False,
    ) -> None:
        """Write down on a socket what it is, for a runtime that did not see it arrive."""
        try:
            self._serialize_socket_attachment(
                ws,
                role=role,
                browser_role=browser_role,
                socket_id=secrets.token_urlsafe(18),
                resume_token=resume_token,
                is_tunnel=is_tunnel,
                only_watches=only_watches,
                visitor=visitor_text(visitor),
            )
        except Exception as exc:
            logger.warning(
                "attachment not written, lost with a hibernation worker_id=%s: %s", self.worker_id, type(exc).__name__
            )
            ws._ut_role = role
            ws._ut_browser_role = browser_role
            ws._ut_is_tunnel = is_tunnel
            ws._ut_only_watches = only_watches
            ws._ut_visitor = visitor

    def recall_sockets(self) -> None:
        """Take up the sockets again that were open before this runtime was started."""
        if self._deleted_at is not None:
            return
        for ws in self._all_live_sockets():
            role = self._socket_role(ws)
            if role == "browser":
                self._restore_browser_identity(ws)
            elif role == "raw":
                self._register_socket(ws, role)
            elif self._worker_generation is not None and self._socket_worker_generation(ws) == self._worker_generation:
                self.worker_ws = ws
                self.lifecycle_state = "running"
        recall_shell(self)

    async def webSocketMessage(self, ws: CFWebSocket, message: Any) -> None:  # noqa: N802
        if getattr(ws, "readyState", _OPEN) != _OPEN:
            # It was closed from here, and what was still on its way counts no more.
            return
        self._restore_worker_id_from_socket(ws)
        if self._deleted_at is not None:
            with contextlib.suppress(Exception):
                ws.close(1001, "session deleted")
            return
        self._record_runtime_activation()
        await self.catch_up_shell()
        role = self._socket_role(ws)
        if role == "worker":
            if not await self.activate_worker_socket(ws):
                return
        else:
            if role == "browser":
                self._restore_browser_identity(ws)
            else:
                self._register_socket(ws, role)
        message = _plain(message)
        size = len(message if isinstance(message, bytes) else message.encode("utf-8", errors="surrogatepass"))
        too_large = size > self.config.limits.max_ws_message_bytes
        if role == "raw":
            if too_large:
                # There is no way to tell somebody who only types what became of it.
                with contextlib.suppress(Exception):
                    ws.close(1009, "message too large")
                return
            async with self.input_delivery_guard():
                await self.push_worker_input(message.decode("latin-1") if isinstance(message, bytes) else message)
            return

        # Tunnel protocol: binary frames from the tunnel agent (worker role).
        if isinstance(message, bytes) and role == "worker":
            if too_large:
                logger.warning("tunnel frame too large worker_id=%s bytes=%d", self.worker_id, size)
                return
            if TYPE_CHECKING:
                from provide.uterm.cloudflare.api.tunnel_routes import handle_tunnel_message
            else:
                try:
                    from provide.uterm.cloudflare.api.tunnel_routes import handle_tunnel_message
                except ImportError:  # pragma: no cover
                    from api.tunnel_routes import handle_tunnel_message  # type: ignore[import-not-found,no-redef]

            await handle_tunnel_message(cast("RuntimeProtocol", self), ws, message)
            return

        raw = message if isinstance(message, str) else str(message)
        await handle_socket_message(cast("RuntimeProtocol", self), ws, raw, is_worker=(role == "worker"))

    async def webSocketClose(self, ws: CFWebSocket, code: int, reason: str, was_clean: bool = True) -> None:  # noqa: N802
        _ = (reason, was_clean)
        # workerd does not answer for a socket that an object may sleep behind,
        # and whoever closed it waits to hear that back.
        with contextlib.suppress(Exception):
            ws.close(_NORMAL_CLOSURE if code in _UNSENDABLE_CODES else code, "")
        await self._leave(ws, "stopped")

    async def webSocketError(self, ws: CFWebSocket, error: Any) -> None:  # noqa: N802
        logger.warning(
            "ws_error worker_id=%s role=%s error=%s", self.worker_id, self._socket_role(ws), type(error).__name__
        )
        await self._leave(ws, "error")

    async def _leave(self, ws: CFWebSocket, state: str) -> None:
        """Let a socket go that closed or failed. *state* is the session's if that was its worker."""
        if self.ws_key(ws) in self._ended_sockets:
            # The object let it go itself, and hears now that it is closed.
            self._ended_sockets.discard(self.ws_key(ws))
            return
        await self._part_with(ws, state)

    async def _part_with(self, ws: CFWebSocket, state: str) -> None:
        """Have a socket gone, and tell everybody else."""
        self._restore_worker_id_from_socket(ws)
        deleted = self._deleted_at is not None
        # By the attachment and the generation, for a runtime that did not see
        # the socket arrive does not have it as its worker_ws.
        role = self._socket_role(ws)
        if role == "browser":
            if not deleted:
                await self._ensure_entry()
                if self._meets_people(ws):
                    gone = {"type": "presence_leave", "user_id": self.ws_key(ws), "ts": time.time()}
                    await self.broadcast_to_browsers(gone)
            if await self.remove_browser_socket(ws):
                await self.broadcast_hijack_state()
            return
        current_worker = role == "worker" and await self.unregister_worker_socket(ws)
        self._remove_ws(ws)
        if current_worker and not deleted:
            self.lifecycle_state = state
            runtime = cast("RuntimeProtocol", self)
            await show(runtime, end_of_all(runtime, ws), final=True)
            await self.broadcast_worker_frame(
                {"type": "worker_disconnected", "worker_id": self.worker_id, "ts": time.time()}
            )
            await self.report_to_registry(connected=False)
