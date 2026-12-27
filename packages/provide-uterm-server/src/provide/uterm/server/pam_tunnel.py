#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Shows the terminal of a login on the relay, through a tunnel.

The terminal is taken from the hub, as a browser would take it: whoever read the
program or its capture socket here would take the output away from the session.
So the bridge is one more browser of the session. A relay that reads slowly is
behind an outbox of its own, and nobody here waits for it.
"""

from __future__ import annotations

import asyncio
import codecs
import contextlib
import time
from typing import TYPE_CHECKING, Any

from starlette.websockets import WebSocket

from provide.telemetry import get_logger
from provide.uterm.control_channel import ControlFrameDecoder, DataChunk
from provide.uterm.server.bridge.browser_outbox import BrowserOutbox, SessionPace
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.tunnel.client import TunnelClient
from provide.uterm.tunnel.protocol import CHANNEL_DATA

if TYPE_CHECKING:
    from provide.uterm.server.bridge.hub import TermHub

logger = get_logger(__name__)

# The size that the terminal over there opens with.
_COLS, _ROWS = 80, 24
# Clears a terminal, before a screen is drawn on it anew.
_CLEAR = "\x1b[H\x1b[2J"


class PamTunnelBridge:
    """The terminal of session *session_id*, joined to the tunnel at *ws_url*.

    What is typed over there reaches the session only if it is *writable*.
    """

    # Whether the session tells its output, and not only its screen: a ``pty`` one does not.
    _has_output = False
    # Whether the next screen is to be drawn even so: there was output before the
    # bridge came, or some was dropped.
    _behind = True
    _outbox: BrowserOutbox | None = None
    _typing: asyncio.Task[None] | None = None

    def __init__(
        self,
        ws_url: str,
        worker_token: str,
        hub: TermHub,
        session_id: str,
        *,
        writable: bool,
        egress_proxy_url: str | None = None,
    ) -> None:
        self._tunnel = TunnelClient(ws_url, token=worker_token, egress_proxy_url=egress_proxy_url)
        self._hub = hub
        self._session_id = session_id
        self._writable = writable
        self._frames = ControlFrameDecoder(max_control_payload_bytes=hub.max_ws_message_bytes)

    async def start(self) -> None:
        """Join the two. Whoever sees it fail calls :meth:`stop`."""
        await self._tunnel.connect()
        await self._tunnel.open_terminal(cols=_COLS, rows=_ROWS)
        principal = Principal(subject_id=f"pam-relay:{self._session_id}", roles=frozenset({"admin"}))
        scope = {"type": "websocket", "state": {"uterm_principal": principal}}
        outbox = BrowserOutbox(
            WebSocket(scope, self._connect, self._deliver),
            SessionPace(),
            idle_limit_s=self._hub.ws_idle_timeout_s,
            last_screen=self._no_screen,
            ask_for_screen=lambda: self._ask_for_screen(outbox.socket),
        )
        await outbox.socket.accept()
        registered = await self._hub.register_browser(self._session_id, outbox.socket, "admin")
        self._outbox = outbox
        # Nobody comes back with it: another tunnel is another one.
        if self._hub.resume_store is not None:
            await self._hub.resume_store.revoke(registered["resume_token"])
        # A worker that is still to come tells its screen by itself.
        if registered["worker_online"]:
            await self._ask_for_screen(outbox.socket)
        self._typing = asyncio.create_task(self._type())
        logger.info("pam_tunnel_started session_id=%s", self._session_id)

    async def stop(self) -> None:
        """End it, and give back what it held."""
        if self._typing is not None:
            self._typing.cancel()
            await asyncio.gather(self._typing, return_exceptions=True)
        await self._leave()

    async def _leave(self) -> None:
        with contextlib.suppress(Exception):
            await self._tunnel.close()
        if self._outbox is not None:
            await self._outbox.stop()
            await self._hub.cleanup_browser_disconnect(self._session_id, self._outbox.socket, False)
            await self._hub.prune_if_idle(self._session_id)
            # Last, so that one who is stopped halfway through does it all again.
            self._outbox = None

    async def _connect(self) -> Any:
        return {"type": "websocket.connect"}

    async def _deliver(self, message: Any) -> None:
        """What the hub sends to a browser. It is for the terminal over there if it is output."""
        if message["type"] == "websocket.close":
            await self._tunnel.close()
        for chunk in self._frames.feed(message.get("text", "")):
            text = self._output(chunk.data) if isinstance(chunk, DataChunk) else self._screen_of(chunk.control)
            if text:
                await self._tunnel.send_data(text.encode())

    def _output(self, text: str) -> str:
        self._has_output = True
        return text

    def _screen_of(self, frame: dict[str, Any]) -> str:
        """What draws the screen in *frame*, unless its output has. All other frames are for browsers."""
        if frame.get("type") != "snapshot" or (self._has_output and not self._behind):
            return ""
        self._behind = False
        return _CLEAR + str(frame.get("screen", "")).replace("\n", "\r\n")

    async def _no_screen(self) -> None:
        """The last one may be older than what was dropped, so a new one is asked for."""

    async def _ask_for_screen(self, browser: WebSocket) -> None:
        self._behind = True
        await self._hub.request_screen_for(self._session_id, browser)

    async def _type(self) -> None:
        """Pass on what is typed over there, until the tunnel ends."""
        decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        try:
            while not (frame := await self._tunnel.recv()).is_eof:
                data = decoder.decode(frame.payload) if frame.channel == CHANNEL_DATA else ""
                if data and self._writable:
                    typed = {"type": "input", "data": data, "ts": time.time()}
                    await self._hub.send_worker(self._session_id, typed)
        except Exception as exc:
            logger.warning("pam_tunnel_ended session_id=%s error=%s", self._session_id, type(exc).__name__)
        await self._leave()
