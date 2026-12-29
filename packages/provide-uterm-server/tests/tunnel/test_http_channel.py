#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for channel 0x03 HTTP inspection frame handling."""

from __future__ import annotations

import json

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.uterm.client import connect_test_ws
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes as _tunnel_registrar
from provide.uterm.tunnel.protocol import CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, encode_frame

# A frame that never comes is a failure, and not a run that hangs.
pytestmark = pytest.mark.timeout(30)


@pytest.fixture
def client():
    hub = TermHub(allow_workers_without_token=True, resolve_browser_role=lambda _ws, _id: "operator")
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[_tunnel_registrar]))
    with TestClient(app) as entered:
        yield entered


class TestHttpChannelBroadcast:
    def test_channel_3_frame_accepted(self, client):
        with client.websocket_connect("/tunnel/test-http") as ws:
            msg = json.dumps({"type": "http_req", "id": "r1", "method": "GET", "url": "/test"}).encode()
            ws.send_bytes(encode_frame(CHANNEL_HTTP, msg))

    def test_invalid_json_on_channel_3(self, client):
        with client.websocket_connect("/tunnel/test-http2") as ws:
            ws.send_bytes(encode_frame(CHANNEL_HTTP, b"not json"))

    def test_terminal_and_http_coexist(self, client):
        with client.websocket_connect("/tunnel/test-http3") as ws:
            ws.send_bytes(encode_frame(CHANNEL_DATA, b"terminal log"))
            ws.send_bytes(
                encode_frame(
                    CHANNEL_HTTP, json.dumps({"type": "http_req", "id": "r1", "method": "GET", "url": "/"}).encode()
                )
            )

    def test_http_response_frame(self, client):
        with client.websocket_connect("/tunnel/test-http4") as ws:
            ws.send_bytes(
                encode_frame(
                    CHANNEL_HTTP,
                    json.dumps(
                        {"type": "http_res", "id": "r1", "status": 200, "status_text": "OK", "duration_ms": 42}
                    ).encode(),
                )
            )


_CONTROL_BEYOND_A_DOUBLE = b'{"type":"snapshot","ts":%s}' % (b"9" * 400)


@pytest.mark.parametrize(
    ("channel", "payload"),
    [
        (CHANNEL_HTTP, b"[]"),
        (CHANNEL_HTTP, b"null"),
        (CHANNEL_HTTP, b'{"type":["http_req"]}'),
        *(
            (CHANNEL_HTTP, b'{"type":"%s","hijacked":true,"owner":"me","data":"forged"}' % forged)
            for forged in (b"hijack_state", b"term", b"worker_disconnected", b"presence_update", b"", b"HTTP_req")
        ),
        (CHANNEL_HTTP, b'{"type":"http_req","ms":NaN}'),
        (CHANNEL_HTTP, b'{"type":"http_req","ms":1e999}'),
        (CHANNEL_HTTP, b'{"type":"http_req","url":"\\ud800"}'),
        (CHANNEL_HTTP, b'{"type":"http_req","a":' + b"[" * 32 + b"]" * 32 + b"}"),
        (CHANNEL_HTTP, b'{"type":"http_req","a":"' + b"x" * (1 << 20) + b'"}'),
        (CHANNEL_HTTP, b"[" * 100_000),
        (CHANNEL_CONTROL, _CONTROL_BEYOND_A_DOUBLE),
        (CHANNEL_CONTROL, b'{"type":"snapshot","screen":"\\ud800"}'),
        (CHANNEL_CONTROL, b'{"type":"close","channel":"x"}'),
        (CHANNEL_CONTROL, b'{"type":"resize","cols":"x","rows":null}'),
    ],
)
def test_no_frame_ends_the_tunnel(client: TestClient, channel: int, payload: bytes) -> None:
    """What a viewer could not read reaches none, and nobody goes down with it."""
    with (
        client.websocket_connect("/tunnel/w1") as tunnel,
        connect_test_ws(client, "/ws/browser/w1/term") as viewer,
    ):
        while viewer.receive_json()["type"] != "hijack_state":
            pass  # not among the viewers before it has this
        tunnel.send_bytes(encode_frame(channel, payload))
        tunnel.send_bytes(encode_frame(CHANNEL_DATA, b"still here"))
        while (frame := viewer.receive_json()).get("data") != "still here":
            assert frame["type"] != "worker_disconnected"
            assert "_channel" not in frame
            assert frame.get("data") != "forged"
