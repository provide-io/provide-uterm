#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm inspect`` passes on what was sent and prints nothing a terminal obeys.

Raw sockets at both ends, because the point is the bytes: which target the
proxy asked for, how long it said the body was, and how many cookies came back.
"""

from __future__ import annotations

import asyncio
import base64
import contextlib
import gzip
import json
from typing import TYPE_CHECKING, Any

import pytest
import uvicorn
import websockets.asyncio.server

from provide.uterm.cli.inspect import _run_inspect
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.tunnel.http_proxy import (
    format_log_line,
    forwarded_request_headers,
    forwarded_response_headers,
    request_path,
)
from provide.uterm.tunnel.protocol import CHANNEL_DATA, CHANNEL_HTTP, decode_frame, encode_frame

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

_LOCALHOST = "127.0.0.1"


class _Wire:
    """An upstream that records requests, a tunnel that records frames."""

    def __init__(self) -> None:
        self.response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
        self.requests: list[tuple[bytes, dict[bytes, bytes], bytes]] = []
        self.events: list[dict[str, Any]] = []
        self.terminal = b""
        self.action: dict[str, Any] | None = None
        self.proxy_port = 0

    async def upstream(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        head = (await reader.readuntil(b"\r\n\r\n")).split(b"\r\n")
        headers = {k.lower(): v.strip() for k, _, v in (line.partition(b":") for line in head[1:] if line)}
        body = await reader.readexactly(int(headers.get(b"content-length", b"0")))
        self.requests.append((head[0], headers, body))
        writer.write(self.response)
        await writer.drain()
        writer.close()

    async def tunnel(self, ws: websockets.asyncio.server.ServerConnection) -> None:
        async for raw in ws:
            assert isinstance(raw, bytes)
            frame = decode_frame(raw)
            if frame.channel == CHANNEL_DATA:
                self.terminal += frame.payload
            elif frame.channel == CHANNEL_HTTP:
                event = json.loads(frame.payload)
                self.events.append(event)
                if event["type"] == "http_req" and self.action is not None:
                    action = {"type": "http_action", "id": event["id"], **self.action}
                    await ws.send(encode_frame(CHANNEL_HTTP, json.dumps(action).encode()))

    async def ask(self, request: bytes) -> bytes:
        reader, writer = await asyncio.open_connection(_LOCALHOST, self.proxy_port)
        writer.write(request)
        try:
            return await asyncio.wait_for(reader.read(), timeout=5)
        finally:
            writer.close()


@pytest.fixture
async def wire(monkeypatch: pytest.MonkeyPatch) -> AsyncIterator[_Wire]:
    wire = _Wire()
    started: asyncio.Future[uvicorn.Server] = asyncio.get_running_loop().create_future()
    startup = uvicorn.Server.startup

    async def recording_startup(self: uvicorn.Server, sockets: Any = None) -> None:
        await startup(self, sockets=sockets)
        started.set_result(self)

    monkeypatch.setattr(uvicorn.Server, "startup", recording_startup)
    async with (
        await asyncio.start_server(wire.upstream, _LOCALHOST, 0) as upstream,
        websockets.asyncio.server.serve(wire.tunnel, _LOCALHOST, 0) as tunnel,
    ):
        task = asyncio.create_task(
            _run_inspect(
                f"ws://{_LOCALHOST}:{next(iter(tunnel.sockets)).getsockname()[1]}",
                "",
                upstream.sockets[0].getsockname()[1],
                0,
                intercept=True,
                intercept_timeout=1.0,
            )
        )
        server = await asyncio.wait_for(started, timeout=5)
        assert server.config.timeout_graceful_shutdown == TerminalDefaults.SHUTDOWN_LIMIT_S
        wire.proxy_port = server.servers[0].sockets[0].getsockname()[1]
        wire.action = {"action": "forward"}
        yield wire
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task


async def test_a_path_that_decodes_to_an_escape_is_printed_as_it_was_sent(
    wire: _Wire, capfd: pytest.CaptureFixture[str]
) -> None:
    await wire.ask(b"GET /a%1b%5d0;owned%07%0d%0a%c2%9b HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
    printed = capfd.readouterr().err
    for text in (printed, wire.terminal.decode()):
        assert "/a%1b%5d0;owned%07%0d%0a%c2%9b" in text
        assert not {"\x1b", "\x07", "\r", "\x9b"} & set(text)


async def test_the_target_asked_for_is_the_target_received(wire: _Wire) -> None:
    await wire.ask(b"GET /a%3Fb%23c%2Fd%25e?q=%20 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
    assert wire.requests[0][0] == b"GET /a%3Fb%23c%2Fd%25e?q=%20 HTTP/1.1"
    assert [e["url"] for e in wire.events if e["type"] == "http_req"] == ["/a%3Fb%23c%2Fd%25e?q=%20"]


@pytest.mark.parametrize("body", [b"", b"x", b"a longer body than the one it replaces"])
async def test_a_modified_body_is_sent_with_its_own_length(wire: _Wire, body: bytes) -> None:
    wire.action = {"action": "modify", "body_b64": base64.b64encode(body).decode()}
    await wire.ask(b"POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
    ((_, headers, received),) = wire.requests
    assert (headers[b"content-length"], received) == (str(len(body)).encode(), body)


async def test_every_cookie_comes_back_on_its_own_line(wire: _Wire) -> None:
    wire.response = (
        b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1; Expires=Wed, 09 Jun 2027 10:18:14 GMT\r\n"
        b"Set-Cookie: b=2\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
    )
    answer = await wire.ask(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
    cookies = [line for line in answer.split(b"\r\n") if line.lower().startswith(b"set-cookie:")]
    assert [c.partition(b":")[2].strip() for c in cookies] == [
        b"a=1; Expires=Wed, 09 Jun 2027 10:18:14 GMT",
        b"b=2",
    ]


async def test_a_decoded_body_does_not_keep_its_encoded_length(wire: _Wire) -> None:
    packed = gzip.compress(b"z" * 1000)
    wire.response = (
        b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: "
        + str(len(packed)).encode()
        + b"\r\nConnection: close\r\n\r\n"
        + packed
    )
    answer = await wire.ask(b"GET / HTTP/1.1\r\nHost: x\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n")
    assert b"z" * 1000 in answer


def test_a_log_line_never_carries_a_control_character() -> None:
    line = format_log_line("GET\x1b[2J", "/\x1b]0;t\x07\r\n\x85\u202e é", 200, 1.0, 0)
    assert line == "← 200 GET%1B[2J /%1B]0;t%07%0D%0A%C2%85%E2%80%AE %C3%A9 (1ms, 0B)"


def test_a_path_without_its_raw_form_is_encoded_again() -> None:
    assert request_path({"path": "/a?b#c%d\x1b"}) == "/a%3Fb%23c%25d%1B"
    assert request_path({"path": "/decoded", "raw_path": b"/as%20sent\xff"}) == "/as%20sent%FF"


def test_request_headers_lose_what_the_proxy_sets_itself() -> None:
    headers = {"Host": "h", "Transfer-Encoding": "chunked", "Content-Length": "5", "X-Keep": "1"}
    assert forwarded_request_headers(headers) == {"X-Keep": "1"}


def test_response_headers_keep_order_and_repeats() -> None:
    headers = [(b"Set-Cookie", b"a"), (b"Content-Length", b"3"), (b"TE", b"x"), (b"set-cookie", b"b")]
    assert forwarded_response_headers([*headers, (b"Transfer-Encoding", b"chunked")]) == headers
    assert forwarded_response_headers([*headers, (b"Content-Encoding", b"gzip")]) == [
        (b"Set-Cookie", b"a"),
        (b"TE", b"x"),
        (b"set-cookie", b"b"),
    ]


async def test_browser_decision_during_notification_is_applied(wire: _Wire, monkeypatch: pytest.MonkeyPatch) -> None:
    """The browser may answer while sending the request frame is still suspended."""
    from provide.uterm.transports.ws_dial import NoRedirectConnection
    from provide.uterm.tunnel.intercept import InterceptDecision, InterceptGate

    resolved = asyncio.Event()
    send = NoRedirectConnection.send
    resolve = InterceptGate.resolve

    async def paused(self: NoRedirectConnection, data: bytes) -> None:
        await send(self, data)
        frame = decode_frame(data)
        if frame.channel == CHANNEL_HTTP and json.loads(frame.payload)["type"] == "http_req":
            await asyncio.wait_for(resolved.wait(), timeout=2)

    def received(self: InterceptGate, rid: str, decision: InterceptDecision) -> bool:
        resolved.set()
        return resolve(self, rid, decision)

    monkeypatch.setattr(NoRedirectConnection, "send", paused)
    monkeypatch.setattr(InterceptGate, "resolve", received)
    wire.action = {"action": "drop"}
    response = await wire.ask(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
    assert resolved.is_set()
    assert response.startswith(b"HTTP/1.1 502 ")
    assert wire.requests == []
