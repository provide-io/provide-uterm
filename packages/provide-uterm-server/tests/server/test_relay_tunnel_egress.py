#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The tunnel endpoint is the relay's answer, so it is dialled as carefully as the relay."""

from __future__ import annotations

import asyncio
import base64
import socket
from contextlib import asynccontextmanager
from pathlib import Path
from typing import TYPE_CHECKING
from unittest.mock import AsyncMock, MagicMock

import pytest
import websockets

from provide.uterm.server import egress, pam_integration
from provide.uterm.server._net import EgressRoute
from provide.uterm.server._ws import connect_checked
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.models import PamConfig
from provide.uterm.server.pam_tunnel import PamTunnelBridge
from provide.uterm.tunnel.client import TunnelClient
from tests.helpers.loopback_proxy import Proxy, Target, listening, server_tls

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

    from websockets.asyncio.server import ServerConnection
    from websockets.http11 import Request, Response

_NAME = "relay.example"
_AMBIENT = ("ws_proxy", "wss_proxy", "http_proxy", "https_proxy", "socks_proxy", "all_proxy")


class _Relay(Target):
    """A WebSocket server that keeps the handshakes it got."""

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        del reader
        writer.close()

    def check(self, connection: ServerConnection, request: Request) -> Response | None:
        self.requests.append(f"{request.headers['Host']} {request.path} {request.headers.get('Authorization')}")
        if request.path == "/moved":
            response = connection.respond(302, "")
            response.headers["Location"] = "/t"
            return response
        return None


@asynccontextmanager
async def _relay(tls: object = None) -> AsyncIterator[_Relay]:
    relay = _Relay()

    async def hold(connection: ServerConnection) -> None:
        await connection.wait_closed()

    async with websockets.serve(hold, "127.0.0.1", 0, process_request=relay.check, ssl=tls) as server:
        relay.port = next(iter(server.sockets)).getsockname()[1]
        yield relay


@pytest.fixture(autouse=True)
def _no_dns(monkeypatch: pytest.MonkeyPatch) -> None:
    # Whatever is dialled was looked up by the guard, whose answer each test decides.
    monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(side_effect=socket.gaierror("no such host")))


async def _open(url: str, proxy: str | None = None) -> None:
    client = TunnelClient(url, "t0ken", egress_proxy_url=proxy)
    await asyncio.wait_for(client.connect(), timeout=5)
    await client.close()


@pytest.mark.parametrize("host", ["169.254.169.254", "[::ffff:169.254.169.254]"])
@pytest.mark.parametrize("proxy", [None, "http://127.0.0.1:1"])
async def test_a_metadata_address_is_not_dialled(host: str, proxy: str | None, monkeypatch: pytest.MonkeyPatch) -> None:
    dialled = MagicMock()
    monkeypatch.setattr(websockets, "connect", dialled)
    with pytest.raises(egress.EgressBlockedError):
        await _open(f"ws://{host}/t", proxy)
    dialled.assert_not_called()


async def test_the_address_that_was_checked_is_the_one_dialled(monkeypatch: pytest.MonkeyPatch) -> None:
    """The name resolves nowhere, and the first of its addresses refuses."""
    monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(return_value=("::1", "127.0.0.1")))
    async with _relay() as relay:
        await _open(f"ws://{_NAME}:{relay.port}/t")
    assert relay.requests == [f"{_NAME}:{relay.port} /t Bearer t0ken"]


async def test_tls_is_verified_against_the_name(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    async with _relay(server_tls(tmp_path, _NAME, monkeypatch)) as relay:
        await _open(f"wss://{_NAME}:{relay.port}/t")
        with pytest.raises(OSError, match="certificate"):
            await _open(f"wss://other.example:{relay.port}/t")
    assert len(relay.requests) == 1


async def test_a_redirect_is_not_followed() -> None:
    async with _relay() as relay:
        with pytest.raises(websockets.exceptions.SecurityError):
            await _open(f"ws://127.0.0.1:{relay.port}/moved")
    assert [request.split()[1] for request in relay.requests] == ["/moved"]


async def test_a_proxy_from_the_environment_is_ignored(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in _AMBIENT:
        monkeypatch.setenv(name, "http://127.0.0.1:1")
        monkeypatch.setenv(name.upper(), "http://127.0.0.1:1")
    monkeypatch.setenv("no_proxy", "")
    async with _relay() as relay:
        await _open(f"ws://127.0.0.1:{relay.port}/t")
    assert len(relay.requests) == 1


@pytest.mark.parametrize(("login", "sent"), [("", None), ("ops:pw@", "ops:pw"), ("ops@", "ops:")])
async def test_it_goes_through_the_configured_proxy(login: str, sent: str | None) -> None:
    async with _relay() as relay:
        proxy = Proxy(relay)
        async with listening(proxy):
            await _open(f"ws://{_NAME}/t", f"http://{login}127.0.0.1:{proxy.port}")
    [connect] = proxy.requests
    assert connect.startswith(f"CONNECT {_NAME}:80 HTTP/1.1\r\n")
    credentials = f"Proxy-Authorization: Basic {base64.b64encode((sent or '').encode()).decode()}\r\n"
    assert (credentials in connect) == (sent is not None)
    assert relay.requests == [f"{_NAME} /t Bearer t0ken"]


async def test_the_proxy_is_dialled_where_it_was_checked_and_verified_by_its_name(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    async with _relay() as relay:
        proxy = Proxy(relay)
        async with listening(proxy, tls=server_tls(tmp_path, "proxy.example", monkeypatch)):
            await _open(f"ws://{_NAME}/t", f"https://proxy.example:{proxy.port}")
            with pytest.raises(OSError, match="certificate"):
                await _open(f"ws://{_NAME}/t", f"https://other.example:{proxy.port}")
    assert len(relay.requests) == 1


async def test_an_ipv6_proxy_address_is_bracketed(monkeypatch: pytest.MonkeyPatch) -> None:
    dialled = AsyncMock()
    monkeypatch.setattr(websockets, "connect", dialled)
    monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(return_value=("::1",)))
    await connect_checked(f"ws://{_NAME}/t", egress_proxy_url="http://proxy.example:3128")
    assert dialled.await_args is not None
    assert dialled.await_args.kwargs["proxy"] == "http://[::1]:3128"


async def test_without_an_address_nothing_is_dialled(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.server._ws.assert_webhook_target_allowed", AsyncMock(return_value=EgressRoute()))
    with pytest.raises(OSError, match="no address to dial"):
        await connect_checked(f"ws://{_NAME}/t")


async def test_a_login_is_bridged_through_the_configured_proxy(
    monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    pam_listener = pytest.importorskip("provide.uterm.pty.pam_listener")
    login = pam_listener.PamEvent(event="open", username="alice", tty="/dev/pts/3", pid=1234, mode="notify")
    monkeypatch.setattr(pam_integration, "_forward_to_relay", AsyncMock())
    answered = AsyncMock(return_value=("t0ken", f"ws://{_NAME}/t?key=hunter2"))
    monkeypatch.setattr(pam_integration, "_create_relay_tunnel", answered)
    config = PamConfig(relay_url="https://localhost", relay_token="t" * 32, auto_session=True)
    registry = MagicMock(create_session=AsyncMock(), hub=TermHub())
    bridges: dict[str, PamTunnelBridge] = {}
    async with _relay() as relay:
        proxy = Proxy(relay)
        async with listening(proxy):
            url = f"http://127.0.0.1:{proxy.port}"
            await pam_integration._on_open(login, config, registry, bridges, egress_proxy_url=url)
            [bridge] = bridges.values()
            await bridge.stop()
            # A relay may name anything; what it names is logged without the credentials.
            answered.return_value = ("t0ken", "ws://169.254.169.254/t?key=hunter2")
            await pam_integration._on_open(login, config, registry, bridges, egress_proxy_url=url)
    assert len(relay.requests) == len(proxy.requests) == 1
    assert "pam_tunnel_start_failed" in caplog.text
    assert "hunter2" not in caplog.text
