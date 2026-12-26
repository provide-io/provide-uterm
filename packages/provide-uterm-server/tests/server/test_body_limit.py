#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""No request has a body of more than 2 MiB, whichever route it is for."""

from __future__ import annotations

import asyncio
import json
from typing import Any

import pytest
import uvicorn

from provide.uterm.server import body_limit, create_server_app, default_server_config
from provide.uterm.server.body_limit import MAX_BODY_BYTES, RequestBodyLimit

_REFUSED = {"detail": "request body too large"}


class _World:
    """An app behind the limit, and the other side of it: what each of them was told."""

    def __init__(self, *messages: dict[str, Any], length: bytes | None = None, scope_type: str = "http") -> None:
        self.messages = list(messages)
        self.given: list[dict[str, Any]] | None = None
        self.sent: list[dict[str, Any]] = []
        self.scope: dict[str, Any] = {"type": scope_type, "headers": [(b"host", b"9999999")]}
        if length is not None:
            self.scope["headers"].append((b"content-length", length))

    async def run(self) -> None:
        await RequestBodyLimit(self._app)(self.scope, self._receive, self._send)

    async def _app(self, scope: Any, receive: Any, send: Any) -> None:
        assert scope is self.scope
        self.given = []
        while not self.given or self.given[-1]["type"] != "http.disconnect":
            self.given.append(await receive())
        await send({"type": "done"})

    async def _receive(self) -> dict[str, Any]:
        return self.messages.pop(0)

    async def _send(self, message: dict[str, Any]) -> None:
        self.sent.append(message)


def _piece(body: bytes, more: bool = True) -> dict[str, Any]:
    return {"type": "http.request", "body": body, "more_body": more}


GONE = {"type": "http.disconnect"}


async def test_a_body_that_may_be_is_given_whole() -> None:
    half = b"x" * (MAX_BODY_BYTES // 2)
    world = _World(_piece(half), _piece(b""), _piece(half, more=False), GONE, length=str(MAX_BODY_BYTES).encode())
    await world.run()
    assert world.given == [_piece(half + half, more=False), GONE]
    assert world.sent == [{"type": "done"}]


async def test_a_message_says_only_what_it_has_to() -> None:
    world = _World({"type": "http.request"}, GONE)
    await world.run()
    assert world.given == [_piece(b"", more=False), GONE]


@pytest.mark.parametrize("length", [None, b"5", b"+9", b""])
async def test_one_that_turns_out_too_long_is_refused(length: bytes | None) -> None:
    world = _World(_piece(b"x" * MAX_BODY_BYTES), _piece(b"x"), _piece(b"rest", more=False), length=length)
    await world.run()
    _assert_refused(world)


@pytest.mark.parametrize("last", [_piece(b"rest", more=False), {"type": "http.request"}, GONE])
async def test_one_that_says_so_is_refused_whatever_comes(last: dict[str, Any]) -> None:
    world = _World(_piece(b"x"), last, length=str(MAX_BODY_BYTES + 1).encode())
    await world.run()
    _assert_refused(world)


def _assert_refused(world: _World) -> None:
    assert (world.given, world.messages) == (None, [])
    body = json.dumps(_REFUSED, separators=(",", ":")).encode()
    headers = [
        (b"content-type", b"application/json"),
        (b"content-length", str(len(body)).encode()),
        (b"connection", b"close"),
    ]
    assert world.sent == [
        {"type": "http.response.start", "status": 413, "headers": headers},
        {"type": "http.response.body", "body": body, "more_body": True},
        {"type": "http.response.body"},
    ]


async def test_nobody_is_listened_to_for_ever(monkeypatch: pytest.MonkeyPatch) -> None:
    """The answer is there at once, and its end a little later."""
    monkeypatch.setattr(body_limit, "LINGER_S", 0.02)
    world = _World(length=str(MAX_BODY_BYTES + 1).encode())
    monkeypatch.setattr(world, "_receive", asyncio.Event().wait)
    async with asyncio.timeout(5):
        await world.run()
    _assert_refused(world)


async def test_a_client_that_goes_before_the_end_has_asked_nothing() -> None:
    world = _World(_piece(b"half of i"), GONE)
    await world.run()
    assert world.given == [GONE]


async def test_what_is_no_request_is_passed_on() -> None:
    world = _World(_piece(b"x" * (MAX_BODY_BYTES + 1)), GONE, length=b"99999999", scope_type="websocket")
    await world.run()
    assert world.given == [_piece(b"x" * (MAX_BODY_BYTES + 1)), GONE]


@pytest.mark.parametrize("declared", [True, False])
async def test_the_refusal_gets_to_whoever_is_still_sending(declared: bool) -> None:
    """Over a real connection, which is closed after it, and before anybody asked who it is."""
    app = create_server_app(default_server_config(), api_only=True)
    server = uvicorn.Server(uvicorn.Config(app, port=0, log_level="critical", lifespan="off"))
    serving = asyncio.create_task(server.serve())
    while not server.started:
        await asyncio.sleep(0.005)
    port = server.servers[0].sockets[0].getsockname()[1]
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    try:
        async with asyncio.timeout(10):
            how = f"Content-Length: {MAX_BODY_BYTES + 1}" if declared else "Transfer-Encoding: chunked"
            writer.write(f"POST /api/sessions HTTP/1.1\r\nHost: localhost\r\n{how}\r\n\r\n".encode())
            if not declared:
                for _ in range(MAX_BODY_BYTES // 65_536 + 1):
                    writer.write(b"10000\r\n" + b"x" * 65_536 + b"\r\n")
            await writer.drain()
            head, _, body = (await reader.read()).partition(b"\r\n\r\n")
    finally:
        writer.close()
        server.should_exit = server.force_exit = True
        await serving
    assert head.startswith(b"HTTP/1.1 413 ")
    assert b"x-content-type-options: nosniff" in head.lower()
    assert json.loads(body) == _REFUSED
