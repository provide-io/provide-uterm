#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Transport-level connect info: the WebSocket upgrade response's cf-ray."""

from __future__ import annotations

from unittest.mock import AsyncMock, MagicMock

import pytest
from provide.uterm.transport_close import TransportConnectInfo
from websockets.datastructures import Headers
from websockets.http11 import Response
from websockets.protocol import State

from provide.uterm.transports.base import ConnectionTransport
from provide.uterm.transports.chaos import ChaosTransport
from provide.uterm.transports.telnet_transport import TelnetTransport
from provide.uterm.transports.ws_transport import WebSocketTransport


def _ws_with_response(response: Response | None) -> MagicMock:
    ws = MagicMock(spec=["send", "recv", "close", "wait_closed", "state", "response"])
    ws.close = AsyncMock()
    ws.state = State.OPEN
    ws.response = response
    return ws


def _upgrade(headers: dict[str, str]) -> Response:
    return Response(101, "Switching Protocols", Headers(headers))


async def _connected(monkeypatch: pytest.MonkeyPatch, ws: MagicMock) -> WebSocketTransport:
    monkeypatch.setattr("websockets.connect", AsyncMock(return_value=ws))
    transport = WebSocketTransport()
    await transport.connect("ignored", 0, url="wss://example.com/ws")
    return transport


def test_ws_connect_info_none_before_connect() -> None:
    assert WebSocketTransport().connect_info() is None


async def test_ws_connect_info_reads_cf_ray_from_upgrade_response(monkeypatch: pytest.MonkeyPatch) -> None:
    ws = _ws_with_response(_upgrade({"Server": "cloudflare", "CF-RAY": "8f2a1b3c4d5e6f70-PDX"}))
    transport = await _connected(monkeypatch, ws)
    assert transport.connect_info() == TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")


async def test_ws_connect_info_without_cf_ray_has_no_fields(monkeypatch: pytest.MonkeyPatch) -> None:
    transport = await _connected(monkeypatch, _ws_with_response(_upgrade({"Server": "nginx"})))
    assert transport.connect_info() == TransportConnectInfo(cf_ray=None, colo=None)


async def test_ws_connect_info_without_response_has_no_fields(monkeypatch: pytest.MonkeyPatch) -> None:
    transport = await _connected(monkeypatch, _ws_with_response(None))
    assert transport.connect_info() == TransportConnectInfo(cf_ray=None, colo=None)


async def test_ws_connect_info_none_after_disconnect(monkeypatch: pytest.MonkeyPatch) -> None:
    transport = await _connected(monkeypatch, _ws_with_response(_upgrade({"cf-ray": "8f2a1b3c4d5e6f70-PDX"})))
    await transport.disconnect()
    assert transport.connect_info() is None


def test_non_ws_transport_has_no_connect_info() -> None:
    assert TelnetTransport().connect_info() is None


class _InfoTransport(ConnectionTransport):
    async def connect(self, host: str, port: int, **kwargs: object) -> None:
        return None

    async def disconnect(self) -> None:
        return None

    async def send(self, data: bytes) -> None:
        return None

    async def receive(self, max_bytes: int, timeout_ms: int) -> bytes:
        return b""

    def is_connected(self) -> bool:
        return True

    def connect_info(self) -> TransportConnectInfo | None:
        return TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")


def test_chaos_transport_delegates_connect_info() -> None:
    chaos = ChaosTransport(_InfoTransport())
    assert chaos.connect_info() == TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")
