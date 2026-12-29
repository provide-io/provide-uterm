#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""First-class inline control-channel WebSocket clients."""

from __future__ import annotations

import asyncio
import contextlib
import json
from collections import deque
from collections.abc import Mapping
from contextlib import asynccontextmanager
from typing import Any, Literal

from provide.uterm.control_channel import (
    ControlChunk,
    ControlFrameDecoder,
    DataChunk,
    encode_control_frame,
    encode_terminal_data,
)

from provide.uterm.transports.ws_dial import DEFAULT_WS_MESSAGE_BYTES, message_limit

WsRole = Literal["browser", "worker"]


def encode_logical_frame(payload: Mapping[str, Any]) -> str:
    """Encode one logical terminal/control frame for the inline WS protocol."""
    frame_type = payload.get("type")
    if frame_type in {"input", "term"}:
        return encode_terminal_data(str(payload.get("data", "")))
    return encode_control_frame(dict(payload))


class LogicalFrameDecoder:
    """Incremental decoder that maps inline chunks back to logical WS frames."""

    def __init__(self, *, role: WsRole) -> None:
        self._role = role
        self._decoder = ControlFrameDecoder()

    def feed(self, raw: str) -> list[dict[str, Any]]:
        return self._map_events(self._decoder.feed(raw))

    def finish(self) -> list[dict[str, Any]]:
        return self._map_events(self._decoder.finish())

    def _map_events(self, events: Any) -> list[dict[str, Any]]:
        frames: list[dict[str, Any]] = []
        for event in events:
            if isinstance(event, ControlChunk):
                frames.append(event.control)
            elif isinstance(event, DataChunk):  # pragma: no branch
                frames.append({"type": self._data_type(), "data": event.data})
        return frames

    def _data_type(self) -> str:
        return "input" if self._role == "worker" else "term"


class _MessageLimit:
    """An oversized message breaks the stream. Never splice later data onto an unfinished frame."""

    def __init__(self, size: int) -> None:
        self._size = message_limit(size)
        self._failed = False

    def check_open(self) -> None:
        if self._failed:
            raise ValueError("message exceeds receive limit")

    def check(self, raw: str) -> str:
        if len(raw) > self._size or len(raw.encode("utf-8")) > self._size:
            self._failed = True
            self.check_open()
        return raw


class SyncInlineWebSocketClient:
    """Codec-aware wrapper for sync Starlette/FastAPI test WebSockets."""

    def __init__(self, websocket: Any, *, role: WsRole, max_message_bytes: int = DEFAULT_WS_MESSAGE_BYTES) -> None:
        self._limit = _MessageLimit(max_message_bytes)
        self._ws = websocket
        self._decoder = LogicalFrameDecoder(role=role)
        self._pending: deque[dict[str, Any]] = deque()

    def __getattr__(self, name: str) -> Any:
        return getattr(self._ws, name)

    def send_frame(self, payload: Mapping[str, Any]) -> None:
        self._ws.send_text(encode_logical_frame(payload))

    def send_json(self, data: Any, mode: str = "text") -> None:
        if not isinstance(data, Mapping):
            raise TypeError(f"expected mapping payload, got {type(data).__name__}")
        self.send_frame(data)

    def recv_frame(self) -> dict[str, Any]:
        while True:
            if self._pending:
                return self._pending.popleft()
            self._limit.check_open()
            self._pending.extend(self._decoder.feed(self._limit.check(self._ws.receive_text())))

    def receive_json(self, mode: str = "text") -> dict[str, Any]:
        return self.recv_frame()


class AsyncInlineWebSocketClient:
    """Codec-aware wrapper for async WebSocket clients."""

    def __init__(self, websocket: Any, *, role: WsRole, max_message_bytes: int = DEFAULT_WS_MESSAGE_BYTES) -> None:
        self._limit = _MessageLimit(max_message_bytes)
        self._ws = websocket
        self._decoder = LogicalFrameDecoder(role=role)
        self._pending: deque[dict[str, Any]] = deque()

    def __getattr__(self, name: str) -> Any:
        return getattr(self._ws, name)

    async def send_frame(self, payload: Mapping[str, Any]) -> None:
        await self._ws.send(encode_logical_frame(payload))

    async def send_json(self, data: Any) -> None:
        if not isinstance(data, Mapping):
            raise TypeError(f"expected mapping payload, got {type(data).__name__}")
        await self.send_frame(data)

    async def send(self, data: Any) -> None:
        if isinstance(data, bytes):
            await self._ws.send(data)
            return
        if isinstance(data, str):
            try:
                parsed = json.loads(data)
            except json.JSONDecodeError:
                await self._ws.send(data)
                return
            if isinstance(parsed, Mapping):
                raise TypeError("bare JSON control strings are not accepted; use send_frame() or send_json()")
        elif isinstance(data, Mapping):
            await self.send_frame(data)
            return
        await self._ws.send(data)

    async def recv_frame(self) -> dict[str, Any]:
        while True:
            if self._pending:
                return self._pending.popleft()
            self._limit.check_open()
            raw = await self._ws.recv()
            if not isinstance(raw, str):
                raise TypeError(f"expected text WebSocket payload, got {type(raw).__name__}")
            self._pending.extend(self._decoder.feed(self._limit.check(raw)))

    async def receive_json(self) -> dict[str, Any]:
        return await self.recv_frame()

    async def recv(self) -> Any:
        frame = await self.recv_frame()
        return json.dumps(frame, ensure_ascii=True)


class _SyncTestWsConnection:
    def __init__(self, client: Any, url: str, args: tuple[Any, ...], kwargs: dict[str, Any], role: WsRole) -> None:
        self._client = client
        self._url = url
        self._args = args
        self._kwargs = kwargs
        self._role = role
        self._ctx: Any = None
        self._ws: SyncInlineWebSocketClient | None = None

    def __enter__(self) -> SyncInlineWebSocketClient:
        self._ctx = self._client.websocket_connect(self._url, *self._args, **self._kwargs)
        raw_ws = self._ctx.__enter__()
        self._ws = SyncInlineWebSocketClient(raw_ws, role=self._role)
        return self._ws

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> Any:
        if self._ctx is None:
            return None
        try:
            return self._ctx.__exit__(exc_type, exc, tb)
        finally:
            self._ctx = None
            self._ws = None

    def __getattr__(self, name: str) -> Any:
        if self._ws is None:
            raise AttributeError(name)
        return getattr(self._ws, name)


def connect_test_ws(client: Any, url: str, *args: Any, role: WsRole | None = None, **kwargs: Any) -> Any:
    """Wrap ``TestClient.websocket_connect`` with the inline protocol client."""
    actual_role = role or ("worker" if "/ws/worker/" in url else "browser")
    return _SyncTestWsConnection(client, url, args, kwargs, actual_role)


async def _drain_until_closed(ws: Any) -> None:
    """Keep consuming so the transport stays readable while the socket closes."""
    with contextlib.suppress(Exception):
        async for _ in ws:
            pass


@asynccontextmanager
async def connect_async_ws(
    uri: str, *args: Any, role: WsRole | None = None, max_message_bytes: int = DEFAULT_WS_MESSAGE_BYTES, **kwargs: Any
) -> Any:
    """Wrap ``websockets.connect`` with the inline protocol client.

    The socket is drained while it closes. websockets stops reading the
    transport once its receive queue fills (default max_queue=16), and a caller
    that reads until it sees what it wants and then leaves this block stops
    consuming with frames still queued. The peer's close frame then sits unread
    in the socket buffer and ``close()`` waits on a reply its own paused reader
    will never collect -- for the full close_timeout, ten seconds by default.
    Measured against the C# server: 29 of 200 exits blocked the full ten
    seconds; with the drain, none.

    A caller that reads to end-of-stream never reaches this state, which is why
    it took a specific shape of consumer to surface: read one frame, leave.
    """
    import websockets

    from provide.uterm.transports.ws_dial import NoRedirectConnection, unquoted

    actual_role = role or ("worker" if "/ws/worker/" in uri else "browser")
    if "max_size" in kwargs:
        raise ValueError("use max_message_bytes to set the receive limit")
    kwargs["max_size"] = message_limit(max_message_bytes)
    kwargs.setdefault("compression", None)
    async with unquoted(uri):
        ws = await websockets.connect(uri, *args, create_connection=NoRedirectConnection, **kwargs)
    try:
        yield AsyncInlineWebSocketClient(ws, role=actual_role, max_message_bytes=max_message_bytes)
    finally:
        sink = asyncio.create_task(_drain_until_closed(ws))
        try:
            with contextlib.suppress(Exception):
                await ws.close()
        finally:
            sink.cancel()
            with contextlib.suppress(BaseException):
                await sink
