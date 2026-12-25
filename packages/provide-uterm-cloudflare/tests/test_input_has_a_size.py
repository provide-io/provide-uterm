#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How much a socket may send at once."""

from __future__ import annotations

import pytest
from cf_session_doubles import Edge

LIMIT = 1024


class _ByteProxy:
    """What Pyodide hands over for a binary message."""

    def __init__(self, data: bytes) -> None:
        self._data = data

    def to_py(self) -> memoryview:
        return memoryview(self._data)


class _OtherByteProxy:
    """The same with the other conversion."""

    def __init__(self, data: bytes) -> None:
        self._data = data

    def to_bytes(self) -> bytes:
        return self._data


def _edge() -> Edge:
    return Edge(MAX_WS_MESSAGE_BYTES=str(LIMIT))


@pytest.mark.parametrize(
    "message", ["x" * (LIMIT + 1), "ä" * (LIMIT // 2 + 1), b"x" * (LIMIT + 1), _ByteProxy(b"x" * (LIMIT + 1))]
)
async def test_too_much_raw_input_ends_the_connection(message: object) -> None:
    edge = _edge()
    worker, raw = await edge.worker(), await edge.raw()
    await edge.runtime.webSocketMessage(raw, message)
    assert worker.take() == []
    assert raw.closed == (1009, "message too large")


@pytest.mark.parametrize(
    ("message", "typed"),
    [
        ("x" * LIMIT, "x" * LIMIT),
        (b"\xe9\x1b[A", "\xe9\x1b[A"),
        (_ByteProxy(b"\xe9ls\r"), "\xe9ls\r"),
        (_OtherByteProxy(b"ls\r"), "ls\r"),
    ],
)
async def test_the_rest_is_typed(message: object, typed: str) -> None:
    edge = _edge()
    worker, raw = await edge.worker(), await edge.raw()
    await edge.runtime.webSocketMessage(raw, message)
    assert [frame["data"] for frame in worker.take()] == [typed]
    assert raw.closed is None


async def test_raw_input_waits_for_its_turn() -> None:
    edge = _edge()
    worker, raw = await edge.worker(), await edge.raw()
    async with edge.runtime.input_delivery_guard():
        import asyncio

        typing = asyncio.create_task(edge.runtime.webSocketMessage(raw, "ls\r"))
        await asyncio.sleep(0)
        assert worker.take() == []
    await typing
    assert len(worker.take()) == 1


async def test_a_tunnel_frame_that_is_too_large_is_passed_over() -> None:
    edge = _edge()
    worker, browser = await edge.worker(), await edge.browser("admin")
    browser.take()
    await edge.runtime.webSocketMessage(worker, b"\x01\x00" + b"x" * LIMIT)
    assert browser.take() == []
    assert worker.closed is None
    await edge.runtime.webSocketMessage(worker, _ByteProxy(b"\x01\x00hello"))
    assert [frame["data"] for frame in browser.take()] == ["hello"]
