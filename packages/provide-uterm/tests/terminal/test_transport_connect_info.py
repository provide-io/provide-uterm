#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""TransportConnectInfo parsing and TransportSession.connect_info lifecycle."""

from __future__ import annotations

import asyncio
import dataclasses
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest
from provide.uterm.transport_close import TransportConnectInfo
from provide.uterm.transport_session import TransportSession
from provide.uterm.ws_session import WebSocketSession

# ---------------------------------------------------------------------------
# TransportConnectInfo.from_headers
# ---------------------------------------------------------------------------


def test_from_headers_normal_ray() -> None:
    info = TransportConnectInfo.from_headers({"CF-Ray": "8f2a1b3c4d5e6f70-PDX"})
    assert info == TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")


def test_from_headers_lowercase_header_name() -> None:
    info = TransportConnectInfo.from_headers({"cf-ray": "8f2a1b3c4d5e6f70-SJC"})
    assert info.cf_ray == "8f2a1b3c4d5e6f70-SJC"
    assert info.colo == "SJC"


def test_from_headers_strips_surrounding_whitespace() -> None:
    info = TransportConnectInfo.from_headers({"Cf-Ray": " 8f2a1b3c4d5e6f70-LHR "})
    assert info == TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-LHR", colo="LHR")


def test_from_headers_ignores_other_headers() -> None:
    info = TransportConnectInfo.from_headers({"Server": "cloudflare", "X-Cf-Ray-Ish": "aa-PDX"})
    assert info == TransportConnectInfo(cf_ray=None, colo=None)


def test_from_headers_missing() -> None:
    assert TransportConnectInfo.from_headers({}) == TransportConnectInfo(cf_ray=None, colo=None)


@pytest.mark.parametrize(
    "value",
    [
        "abc",  # no dash
        "8f2a1b3c4d5e6f70-",  # empty colo
        "-PDX",  # empty ray id
        "8f2a1b3c4d5e6f70-pdx",  # colo not uppercase
        "8f2a1b3c4d5e6f70-PD1",  # colo not letters
        "8f2a 1b3c-PDX",  # whitespace inside the ray id
        "",
    ],
)
def test_from_headers_malformed_yields_no_guess(value: str) -> None:
    assert TransportConnectInfo.from_headers({"cf-ray": value}) == TransportConnectInfo(cf_ray=None, colo=None)


def test_from_headers_reads_websockets_headers_case_insensitively() -> None:
    from websockets.datastructures import Headers

    headers = Headers()
    headers["CF-RAY"] = "8f2a1b3c4d5e6f70-PDX"
    assert TransportConnectInfo.from_headers(headers).colo == "PDX"


def test_from_headers_duplicate_websockets_header_is_malformed() -> None:
    from websockets.datastructures import Headers

    headers = Headers()
    headers["cf-ray"] = "8f2a1b3c4d5e6f70-PDX"
    headers["cf-ray"] = "9f2a1b3c4d5e6f70-SJC"
    assert TransportConnectInfo.from_headers(headers) == TransportConnectInfo(cf_ray=None, colo=None)


def test_connect_info_is_frozen() -> None:
    info = TransportConnectInfo(cf_ray="a-PDX", colo="PDX")
    with pytest.raises(dataclasses.FrozenInstanceError):
        info.colo = "SJC"  # type: ignore[misc]


# ---------------------------------------------------------------------------
# TransportSession.connect_info
# ---------------------------------------------------------------------------


class _IdleTransport:
    """Duck-typed transport with no connect_info hook (like a telnet fake)."""

    def __init__(self) -> None:
        self.connected = False

    async def connect(self, *args: Any, **kwargs: Any) -> None:
        self.connected = True

    async def disconnect(self) -> None:
        self.connected = False

    async def send(self, data: bytes) -> None:
        return None

    async def receive(self, max_bytes: int, timeout_ms: int) -> bytes:
        await asyncio.sleep(0.01)
        return b""

    def is_connected(self) -> bool:
        return self.connected


class _Session(TransportSession):
    async def _connect_transport(self) -> None:
        await self._transport.connect("h", 1)


class _InfoSession(_Session):
    """A session whose transport reports a sequence of connect infos."""

    def __init__(self, infos: list[TransportConnectInfo | None]) -> None:
        super().__init__(_IdleTransport())  # type: ignore[arg-type]
        self._infos = infos

    def _transport_connect_info(self) -> TransportConnectInfo | None:
        return self._infos.pop(0)


def test_connect_info_none_before_connect() -> None:
    assert TransportSession(_IdleTransport()).connect_info is None  # type: ignore[arg-type]


async def test_connect_info_none_for_transport_without_hook() -> None:
    session = _Session(_IdleTransport())  # type: ignore[arg-type]
    await session.connect()
    try:
        assert session.connect_info is None
    finally:
        await session.close()


async def test_connect_info_set_after_connect_and_updated_on_reconnect() -> None:
    first = TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")
    second = TransportConnectInfo(cf_ray="9f2a1b3c4d5e6f70-SJC", colo="SJC")
    session = _InfoSession([first, second])
    await session.connect()
    assert session.connect_info == first
    await session.close()
    # close does not erase what the last connection landed on.
    assert session.connect_info == first
    await session.connect()
    assert session.connect_info == second
    await session.close()


async def test_connect_info_kept_when_reconnect_fails() -> None:
    first = TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")
    session = _InfoSession([first])
    await session.connect()
    await session.close()

    async def _boom(*args: Any, **kwargs: Any) -> None:
        raise ConnectionError("refused")

    session._transport.connect = _boom  # type: ignore[method-assign]
    with pytest.raises(ConnectionError):
        await session.connect()
    assert session.connect_info == first


async def test_ws_session_takes_connect_info_from_its_transport() -> None:
    info = TransportConnectInfo(cf_ray="8f2a1b3c4d5e6f70-PDX", colo="PDX")
    session = WebSocketSession("wss://example.com/ws")
    transport = MagicMock()
    transport.connect = AsyncMock()
    transport.disconnect = AsyncMock()
    transport.receive = AsyncMock(return_value=b"")
    transport.connect_info = MagicMock(return_value=info)
    session._transport = transport

    assert session.connect_info is None
    await session.connect()
    try:
        assert session.connect_info is info
        transport.connect_info.assert_called_once_with()
    finally:
        await session.close()
