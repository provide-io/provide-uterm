#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""WebSocketTransport — WebSocket client implementing ConnectionTransport."""

from __future__ import annotations

import asyncio
import contextlib
from typing import Any
from urllib.parse import urlsplit, urlunsplit

try:
    import websockets
    from websockets.asyncio.client import ClientConnection
    from websockets.exceptions import ConnectionClosed, InvalidStatus, InvalidURI, SecurityError
    from websockets.protocol import State
except ImportError as _e:
    raise ImportError(
        "websockets is required for WebSocket transport: pip install 'provide-uterm-client[websocket]'"
    ) from _e

from provide.telemetry import get_logger
from provide.uterm.transport_close import (
    CloseInitiator,
    TransportClose,
    TransportClosedError,
    TransportConnectInfo,
    close_from_exception,
)

from provide.uterm.transports.base import ConnectionTransport

logger = get_logger(__name__)


_UNREADABLE = "***"


def _shown_url(url: str) -> str:
    """*url* as errors and logs may show it: no user info, query or fragment.

    Any of the three can hold a credential. A URL that cannot be read is not
    shown at all: a password with a ``/`` in it is found where the port belongs.
    """
    try:
        parts = urlsplit(url)
        _ = parts.port
    except ValueError:
        return _UNREADABLE
    return urlunsplit((parts.scheme, parts.netloc.rpartition("@")[2], parts.path, "", ""))


def _close_from_websockets(exc: ConnectionClosed) -> TransportClose:
    """Attribute a websockets close to the side whose close frame came first."""
    rcvd, sent = exc.rcvd, exc.sent
    if rcvd is not None and (sent is None or exc.rcvd_then_sent):
        return TransportClose(CloseInitiator.REMOTE, code=rcvd.code, reason=rcvd.reason, detail=str(exc))
    if sent is not None:
        return TransportClose(CloseInitiator.LOCAL, code=sent.code, reason=sent.reason, detail=str(exc))
    return TransportClose(CloseInitiator.UNKNOWN, detail=str(exc))


class _NoRedirectConnection(ClientConnection):
    """Stop redirects at the handshake, before the opener can follow them."""

    async def handshake(self, *args: Any, **kwargs: Any) -> None:
        try:
            await super().handshake(*args, **kwargs)
        except InvalidStatus as exc:
            if 300 <= exc.response.status_code < 400:
                raise SecurityError("WebSocket upgrade redirect refused") from exc
            raise


class WebSocketTransport(ConnectionTransport):
    """WebSocket client implementing the ConnectionTransport interface."""

    def __init__(self, *, text_frame_encoding: str = "latin-1") -> None:
        self._url: str | None = None
        self._ws: Any = None
        self._connected = False
        # Byte-oriented BBS gateways historically place each terminal byte in
        # the same-valued WebSocket text code point, hence the latin-1 default.
        # Unicode-native terminal servers can opt into UTF-8 explicitly.
        self._text_frame_encoding = text_frame_encoding

    async def connect(self, host: str, port: int, **kwargs: Any) -> None:
        """Connect to WebSocket.

        Args:
            host: Ignored if url is provided, otherwise used for wss://host:port.
            port: Ignored if url is provided.
            url: The full WebSocket URL to connect to.
        """
        # A `url` kwarg wins; otherwise build wss://host:port. The fallback
        # always yields a non-empty URL, so the only failure mode below is a
        # real websockets.connect error (no unreachable "no URL" branch).
        self._url = kwargs.get("url") or f"wss://{host}:{port}"

        forwarded: dict[str, Any] = {}
        # origin/additional_headers let a bot present an allowed Origin (and UA)
        # so a worker that gates cross-origin upgrades (the 4403 path) accepts it.
        for key in ("max_size", "ping_interval", "ping_timeout", "close_timeout", "origin", "additional_headers"):
            value = kwargs.get(key)
            if value is not None:
                forwarded[key] = value

        # Explicit None disables the opening deadline upstream; omission keeps
        # websockets' existing default. Keep this separate from nullable headers.
        if "open_timeout" in kwargs:
            forwarded["open_timeout"] = kwargs["open_timeout"]
        if not kwargs.get("follow_redirects", True):
            forwarded["create_connection"] = _NoRedirectConnection

        try:
            self._ws = await websockets.connect(self._url, **forwarded)
            self._connected = True
            logger.debug("WebSocketTransport connected to %s", _shown_url(self._url))
        except Exception as exc:
            self._connected = False
            shown = _shown_url(self._url)
            cause: Exception | None = exc
            if isinstance(exc, InvalidURI):
                cause = ValueError(exc.msg)  # its own text begins with the URL
            elif shown == _UNREADABLE:
                cause = None  # it quotes what stands where the port belongs
            raise ConnectionError(f"Failed to connect to {shown}") from cause

    async def disconnect(self) -> None:
        """Close the connection."""
        self._connected = False
        if self._ws:
            with contextlib.suppress(Exception):
                await self._ws.close()
            self._ws = None

    async def send(self, data: bytes) -> None:
        """Send bytes as a WebSocket TEXT frame.

        The ``websockets`` library maps ``str`` -> TEXT (opcode 1) and ``bytes``
        -> BINARY (opcode 2). The uterm control plane and the text-based
        Cloudflare Worker speak TEXT frames, so the incoming UTF-8 bytes (already
        encoded by ``TransportSession.send`` with ``errors="replace"``) are
        decoded back to ``str`` here to force a TEXT frame — a BINARY frame
        arrives at the worker as a ``JsProxy`` and is silently dropped.
        ``errors="replace"`` keeps the decode total for any direct-bytes caller.
        Telnet stays BINARY via its own (byte-protocol) transport.
        """
        if not self._connected or not self._ws:
            raise ConnectionError("Not connected")

        try:
            await self._ws.send(data.decode("utf-8", errors="replace"))
        except ConnectionClosed as exc:
            await self.disconnect()
            raise TransportClosedError("Connection closed", _close_from_websockets(exc)) from exc

    async def receive(self, max_bytes: int, timeout_ms: int) -> bytes:
        """Receive bytes.

        Note: ``max_bytes`` is advisory and ignored — WebSocket is a
        message-framed transport, so each ``recv()`` yields one whole frame.
        Chunking to ``max_bytes`` would corrupt that framing, so the full
        message is always returned.
        """
        if not self._connected or not self._ws:
            raise ConnectionError("Not connected")

        try:
            message = await asyncio.wait_for(self._ws.recv(), timeout=timeout_ms / 1000.0)
            # Text frames are converted back to terminal bytes using the
            # target's wire dialect. Binary frames already contain bytes.
            if isinstance(message, str):
                return message.encode(self._text_frame_encoding, errors="replace")
            return bytes(message)
        except TimeoutError:
            # asyncio.TimeoutError is TimeoutError on 3.11+: a read timeout
            # yields no data rather than tearing down the connection.
            return b""
        except ConnectionClosed as exc:
            await self.disconnect()
            raise TransportClosedError("Connection closed", _close_from_websockets(exc)) from exc
        except Exception as exc:
            # Narrow by design: CancelledError is a BaseException on 3.11+, so
            # it is NOT swallowed here and cancellation propagates correctly.
            await self.disconnect()
            raise TransportClosedError("WebSocket receive error", close_from_exception(exc)) from exc

    def connect_info(self) -> TransportConnectInfo | None:
        """The ``cf-ray`` of the current connection's upgrade (HTTP 101) response.

        Read from ``ClientConnection.response``, which websockets sets during the
        opening handshake. ``None`` while not connected.
        """
        if self._ws is None:
            return None
        response = self._ws.response
        if response is None:
            return TransportConnectInfo()
        return TransportConnectInfo.from_headers(response.headers)

    def is_connected(self) -> bool:
        """Check if connection is active.

        websockets 16.0 ``ClientConnection`` has no ``.closed`` attribute;
        liveness is read from the ``.state`` enum (``State.OPEN``).
        """
        return self._connected and self._ws is not None and self._ws.state is State.OPEN
