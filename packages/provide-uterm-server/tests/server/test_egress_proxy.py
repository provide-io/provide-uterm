#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``security.egress_proxy_url``: every webhook leaves through the operator's proxy, or not at all."""

from __future__ import annotations

import asyncio
import base64
import datetime as dt
import json
import logging
import re
import socket
import ssl
import time
from contextlib import asynccontextmanager
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, MagicMock, patch

import httpx2
import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

from provide.uterm.server import _http, egress, pam_integration
from provide.uterm.server._net import EgressRoute
from provide.uterm.server.app.factory_sweeps import node_registry_heartbeat
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.models import PamConfig, SecurityConfig, ServerConfig
from provide.uterm.server.webhooks import WebhookConfig, WebhookManager
from tests.helpers.operator_webhooks import OPERATOR_WEBHOOKS

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

_NAME = "hook.example"
_SETTING = "http://proxy.example:3128"
_AMBIENT = ("http_proxy", "https_proxy", "all_proxy")


@pytest.fixture(autouse=True)
def _no_retries_and_no_dns(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.server.webhooks._RETRY_DELAYS", ())
    # A proxy-only network: no target name resolves here.
    monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(side_effect=socket.gaierror("no such host")))


async def _head(reader: asyncio.StreamReader) -> str:
    return (await reader.readuntil(b"\r\n\r\n")).decode()


class _Target:
    """A server that keeps the requests it got."""

    def __init__(self) -> None:
        self.requests: list[str] = []
        self.port = 0

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.requests.append(await _head(reader))
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
        await writer.drain()
        writer.close()


class _Proxy(_Target):
    """A forward proxy that takes every request to ``upstream``, whatever it names."""

    def __init__(self, upstream: _Target, *, refuse: bool = False) -> None:
        super().__init__()
        self._upstream = upstream
        self._refuse = refuse

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        head = await _head(reader)
        self.requests.append(head)
        if self._refuse:
            writer.write(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n")
            await writer.drain()
            writer.close()
            return
        up_reader, up_writer = await asyncio.open_connection("127.0.0.1", self._upstream.port)
        if head.startswith("CONNECT "):
            writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
        else:
            up_writer.write(head.encode())

        async def pump(source: asyncio.StreamReader, sink: asyncio.StreamWriter) -> None:
            while data := await source.read(65536):
                sink.write(data)
                await sink.drain()
            sink.close()

        await asyncio.gather(pump(reader, up_writer), pump(up_reader, writer), return_exceptions=True)


@asynccontextmanager
async def _listening(*servers: _Target, tls: ssl.SSLContext | None = None) -> AsyncIterator[None]:
    """Run the servers on free loopback ports; ``tls`` applies to the first."""
    started = []
    for index, server in enumerate(servers):
        listener = await asyncio.start_server(server.serve, "127.0.0.1", 0, ssl=tls if index == 0 else None)
        server.port = listener.sockets[0].getsockname()[1]
        started.append(listener)
    try:
        yield
    finally:
        for listener in started:
            listener.close()


def _server_tls(directory: Path, name: str, monkeypatch: pytest.MonkeyPatch) -> ssl.SSLContext:
    """A TLS identity for *name* that the client trusts."""
    key = ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, name)])
    now = dt.datetime.now(dt.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - dt.timedelta(hours=1))
        .not_valid_after(now + dt.timedelta(hours=1))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName(name)]), critical=False)
        .sign(key, hashes.SHA256())
    )
    pem = directory / "server.pem"
    pem.write_bytes(
        key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption())
        + certificate.public_bytes(serialization.Encoding.PEM)
    )
    trusted = directory / "ca.pem"
    trusted.write_bytes(certificate.public_bytes(serialization.Encoding.PEM))
    monkeypatch.setenv("SSL_CERT_FILE", str(trusted))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(pem)
    return context


async def _deliver(url: str, proxy: str | None, **options: Any) -> dict[str, int]:
    """Deliver one session webhook; return the counters it moved."""
    counted: dict[str, int] = {}
    manager = WebhookManager(
        egress_proxy_url=proxy,
        on_metric=lambda name, value: counted.update({name: counted.get(name, 0) + value}),
        **options,
    )
    cfg = WebhookConfig("wh1", "s1", url, None, None, None)
    await asyncio.wait_for(manager._deliver(cfg, {"type": "snapshot"}), timeout=10)
    return counted


async def test_https_goes_through_a_connect_tunnel(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy, tls=_server_tls(tmp_path, _NAME, monkeypatch)):
        assert await _deliver(f"https://{_NAME}/in", f"http://127.0.0.1:{proxy.port}") == {}
    [connect] = proxy.requests
    assert connect.startswith(f"CONNECT {_NAME}:443 HTTP/1.1\r\n")
    [request] = target.requests
    assert request.startswith("POST /in HTTP/1.1\r\n")
    assert f"host: {_NAME}\r\n" in request.lower()


async def test_an_ipv6_target_is_bracketed_for_the_proxy() -> None:
    target = _Target()
    proxy = _Proxy(target, refuse=True)
    async with _listening(target, proxy):
        for url in ("https://[2606:2800:220:1::1]/in", "http://[2606:2800:220:1::1]:8080/in"):
            await _deliver(url, f"http://127.0.0.1:{proxy.port}")
    assert [request.split(" HTTP/")[0] for request in proxy.requests] == [
        "CONNECT [2606:2800:220:1::1]:443",
        "POST http://[2606:2800:220:1::1]:8080/in",
    ]


async def test_a_proxy_reached_over_tls_is_verified_by_its_own_name(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target):
        async with _listening(proxy, tls=_server_tls(tmp_path, "proxy.example", monkeypatch)):
            with patch.object(egress, "_resolve_cached", AsyncMock(return_value=("127.0.0.1",))):
                assert await _deliver(f"http://{_NAME}/in", f"https://proxy.example:{proxy.port}") == {}
                counted = await _deliver(f"http://{_NAME}/in", f"https://other.example:{proxy.port}")
    assert counted == {"webhook_delivery_giving_up_total": 1}
    assert len(target.requests) == 1


async def test_the_tunnel_ends_at_the_named_target_or_nowhere(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The proxy hands the tunnel to somebody else, who has a certificate for another name."""
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy, tls=_server_tls(tmp_path, "other.example", monkeypatch)):
        counted = await _deliver(f"https://{_NAME}/in", f"http://127.0.0.1:{proxy.port}")
    assert counted == {"webhook_delivery_giving_up_total": 1}
    assert target.requests == []


async def test_plain_http_is_requested_from_the_proxy() -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy):
        assert await _deliver(f"http://{_NAME}:8080/in?a=b", f"http://127.0.0.1:{proxy.port}") == {}
    [request] = proxy.requests
    assert request.startswith(f"POST http://{_NAME}:8080/in?a=b HTTP/1.1\r\n")


@pytest.mark.parametrize("caller", OPERATOR_WEBHOOKS)
async def test_every_operator_webhook_uses_it(caller: str) -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy):
        options = {"egress_proxy_url": f"http://127.0.0.1:{proxy.port}"}
        await asyncio.wait_for(OPERATOR_WEBHOOKS[caller](f"http://{_NAME}:8080/in", options), timeout=10)
    assert [request.split(" ")[1].startswith(f"http://{_NAME}:8080/in") for request in proxy.requests] == [True]


async def test_the_credentials_are_sent_to_the_proxy_and_never_logged(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    caplog.set_level(logging.DEBUG)
    target = _Target()
    proxy = _Proxy(target)
    refusing = _Proxy(target, refuse=True)
    setting = "http://ops:hunter%402@127.0.0.1"  # pragma: allowlist secret
    async with _listening(target, proxy, refusing, tls=_server_tls(tmp_path, _NAME, monkeypatch)):
        assert await _deliver(f"https://{_NAME}/in", f"{setting}:{proxy.port}") == {}
        await _deliver(f"https://{_NAME}/in", f"{setting}:{refusing.port}")
        # A proxy that is not there.
        await _deliver(f"https://{_NAME}/in", f"{setting}:1")
    expected = base64.b64encode(b"ops:hunter@2").decode()
    for request in (*proxy.requests, *refusing.requests):
        assert f"proxy-authorization: basic {expected.lower()}" in request.lower()
    assert "authorization" not in target.requests[0].lower()
    assert len(target.requests) == 1
    assert caplog.text
    for secret in ("hunter", expected):
        assert secret not in caplog.text


@pytest.mark.parametrize("scheme", ["http", "https"])
async def test_no_direct_connection_when_the_proxy_is_down(scheme: str) -> None:
    """The target is up and its name resolves; only the proxy is missing."""
    target = _Target()
    async with _listening(target):
        with patch.object(egress, "_resolve_cached", AsyncMock(return_value=("127.0.0.1",))):
            counted = await _deliver(f"{scheme}://{_NAME}:{target.port}/in", "http://127.0.0.1:1")
    assert counted == {"webhook_delivery_giving_up_total": 1}
    assert target.requests == []


@pytest.mark.parametrize("answer", [("169.254.169.254",), ("::ffff:169.254.169.254",), (), socket.gaierror("no")])
async def test_a_proxy_name_that_leads_nowhere_good_is_an_unreachable_proxy(answer: Any) -> None:
    lookup = AsyncMock(side_effect=answer) if isinstance(answer, OSError) else AsyncMock(return_value=answer)
    with patch.object(egress, "_resolve_cached", lookup):
        counted = await _deliver(f"http://{_NAME}/in", "http://proxy.example:3128")
    # Not a blocked destination, which would retire the webhook.
    assert counted == {"webhook_delivery_giving_up_total": 1}
    lookup.assert_awaited_once_with("proxy.example")


async def test_the_proxy_is_dialled_at_the_address_that_was_checked() -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy):
        # The first of its addresses refuses the connection.
        lookup = AsyncMock(return_value=("::1", "127.0.0.1"))
        with patch.object(egress, "_resolve_cached", lookup):
            assert await _deliver(f"http://{_NAME}/in", f"http://proxy.example:{proxy.port}") == {}
    assert len(proxy.requests) == 1


_REFUSED = [
    "169.254.169.254",
    "169.254.169.254.",
    "[::ffff:169.254.169.254]",
    "[64:ff9b::169.254.169.254]",
    "[fd00:ec2::254]",
    "metadata.google.internal",
    "Metadata.Google.Internal.",
    # Spellings that a proxy may read as an address this server does not see.
    "169.254.43518",
    "0xa9fea9fe",
    "0xA9.254.169.254",
    "2852039166",
    "\uff11\uff16\uff19.254.169.254",
    "169.254.169%2e254",
]


@pytest.mark.parametrize("host", _REFUSED)
async def test_a_metadata_literal_never_reaches_the_proxy(host: str) -> None:
    proxy = _Proxy(_Target())
    async with _listening(proxy):
        url = f"http://{host}/latest"
        setting = f"http://127.0.0.1:{proxy.port}"
        assert await _deliver(url, setting) == {"webhook_delivery_blocked_total": 1}
        with pytest.raises(egress.EgressBlockedError):
            await egress.assert_webhook_target_allowed(url, egress_proxy_url=setting)
        with pytest.raises(ValueError, match="not allowed"):
            WebhookManager(egress_proxy_url=setting).validate_url(url)
    assert proxy.requests == []


async def test_an_internal_literal_is_refused_to_a_session_and_not_to_the_operator() -> None:
    setting = "http://127.0.0.1:3128"
    assert await _deliver("http://10.0.0.1/in", setting) == {"webhook_delivery_blocked_total": 1}
    route = await egress.assert_webhook_target_allowed("http://10.0.0.1/in", egress_proxy_url=setting)
    assert route == EgressRoute(("127.0.0.1",), setting)


@pytest.mark.parametrize("url", ["ftp://hook.example/", "http:///in"])
async def test_the_scheme_and_host_rules_hold_with_a_proxy(url: str) -> None:
    assert await _deliver(url, "http://127.0.0.1:1") == {"webhook_delivery_blocked_total": 1}


@pytest.mark.parametrize("setting", [False, True], ids=["unset", "set"])
@pytest.mark.parametrize("caller", ["session webhook", *OPERATOR_WEBHOOKS])
async def test_a_proxy_from_the_environment_is_ignored(
    caller: str, setting: bool, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = _Target()
    chosen = _Proxy(target)
    hostile = _Proxy(target)
    async with _listening(target, chosen, hostile):
        for name in _AMBIENT:
            monkeypatch.setenv(name, f"http://127.0.0.1:{hostile.port}")
            monkeypatch.setenv(name.upper(), f"http://127.0.0.1:{hostile.port}")
        # With the proxy set, being on this list would mean "connect directly".
        for name in ("no_proxy", "NO_PROXY"):
            monkeypatch.setenv(name, _NAME if setting else "")
        proxy = f"http://127.0.0.1:{chosen.port}" if setting else None
        url = f"http://{_NAME}:{target.port}/in"
        if not setting:
            monkeypatch.setattr(egress, "_resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
        if caller == "session webhook":
            options = {"resolver": lambda _host: ("127.0.0.1",), "allow_loopback_destinations": True}
            assert await _deliver(url, proxy, **options) == {}
        else:
            await asyncio.wait_for(OPERATOR_WEBHOOKS[caller](url, {"egress_proxy_url": proxy}), timeout=10)
    assert hostile.requests == []
    assert len(target.requests) == 1
    assert len(chosen.requests) == int(setting)


@pytest.mark.parametrize("host", ["127.0.0.1", "localhost", "app.localhost", "LOCALHOST."])
async def test_a_permitted_loopback_destination_is_dialled_directly(host: str) -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy):
        url = f"http://{host}:{target.port}/in"
        setting = f"http://127.0.0.1:{proxy.port}"
        manager = WebhookManager(egress_proxy_url=setting, allow_loopback_destinations=True)
        assert manager.validate_url(url) == url
        assert await _deliver(url, setting, allow_loopback_destinations=True) == {}
        # Not permitted, it goes nowhere at all.
        with pytest.raises(ValueError, match="not allowed"):
            WebhookManager(egress_proxy_url=setting).validate_url(url)
        assert await _deliver(url, setting) == {"webhook_delivery_blocked_total": 1}
        # Nor does it while the session is shared, though permitted.
        shared = {"s1": {"expires_at": time.time() + 60}}
        counted = await _deliver(url, setting, allow_loopback_destinations=True, tunnel_tokens=shared)
        assert counted == {"webhook_delivery_blocked_tunnel_total": 1}
        # A share says nothing about a proxied destination.
        elsewhere = f"http://{_NAME}/in"
        assert await _deliver(elsewhere, setting, allow_loopback_destinations=True, tunnel_tokens=shared) == {}
    assert len(target.requests) == 2
    assert len(proxy.requests) == 1


async def test_an_operator_target_on_this_machine_is_dialled_directly() -> None:
    setting = "http://127.0.0.1:3128"
    for host, addresses in (("0.0.0.0", ("0.0.0.0",)), ("localhost", ("127.0.0.1", "::1"))):
        route = await egress.assert_webhook_target_allowed(f"http://{host}/", egress_proxy_url=setting)
        assert route == EgressRoute(addresses)


async def test_registration_does_not_resolve_a_name_the_proxy_will() -> None:
    with patch("socket.getaddrinfo", side_effect=AssertionError("resolved")):
        manager = WebhookManager(egress_proxy_url="http://127.0.0.1:3128")
        cfg = await manager.register("s1", f"https://{_NAME}/in")
        await manager.shutdown()
    assert cfg.url == f"https://{_NAME}/in"


async def test_a_pooled_client_closes_its_proxy_connections() -> None:
    target = _Target()
    proxy = _Proxy(target)
    async with _listening(target, proxy):
        client = _http.async_client(timeout=5.0, route=EgressRoute())
        route = EgressRoute(("127.0.0.1",), f"http://127.0.0.1:{proxy.port}")
        for _ in range(2):
            assert (await client.get(f"http://{_NAME}/", extensions=_http.via(route))).status_code == 200
        transport: Any = client._transport
        with patch.object(transport._proxied, "aclose", AsyncMock(wraps=transport._proxied.aclose)) as closed:
            await client.aclose()
        closed.assert_awaited_once()
    assert len(proxy.requests) == 2


async def test_without_an_address_the_proxy_is_not_looked_up_again() -> None:
    async with _http.async_client(timeout=1.0, route=EgressRoute((), "http://localhost:3128")) as client:
        with pytest.raises(httpx2.ConnectError, match="no address to dial"):
            await client.get(f"http://{_NAME}/")


class _Heartbeats:
    """Stands in for the discovery client, keeping what it was built with."""

    built: list[dict[str, Any]] = []

    def __init__(self, **options: Any) -> None:
        self.built.append(options)
        raise RuntimeError("seen enough")


async def test_discovery_heartbeats_are_given_it(monkeypatch: pytest.MonkeyPatch) -> None:
    config = config_from_mapping(
        {
            "security": {"egress_proxy_url": _SETTING},
            "governance": {"discovery_provider": "webhook", "registry_webhook_url": f"https://{_NAME}/beat"},
        }
    )
    monkeypatch.setattr("provide.uterm.server.discovery.WebhookDiscoveryProvider", _Heartbeats)
    with pytest.raises(RuntimeError, match="seen enough"):
        await node_registry_heartbeat(config=config, hub=MagicMock())
    assert _Heartbeats.built[-1]["egress_proxy_url"] == _SETTING


async def test_a_pam_login_reports_through_it(monkeypatch: pytest.MonkeyPatch) -> None:
    """From the config to the owner hook and the relay, for the open and the close."""
    pam_listener = pytest.importorskip("provide.uterm.pty.pam_listener")
    target = _Target()
    proxy = _Proxy(target)
    login = {"username": "alice", "tty": "/dev/pts/3", "pid": 1234, "mode": "capture"}
    capture_socket = "/run/uterm/uterm-cap-1234.sock"

    class Listener:
        def __init__(self, *_args: Any, **_kwargs: Any) -> None: ...

        async def start(self, handle: Any) -> None:
            await handle(pam_listener.PamEvent(event="open", capture_socket=capture_socket, **login))
            await asyncio.gather(*pam_integration._hook_tasks)
            await handle(pam_listener.PamEvent(event="close", **login))
            raise asyncio.CancelledError

    monkeypatch.setattr(pam_listener, "PamNotifyListener", Listener)
    monkeypatch.setattr(pam_integration, "capture_socket_allowed", lambda *_args: True)
    registry = MagicMock(create_session=AsyncMock(), delete_session=AsyncMock(), update_session=AsyncMock())
    async with _listening(target, proxy):
        config = ServerConfig(
            pam=PamConfig(
                notify_socket="/run/uterm/notify.sock",
                mode="capture",
                capture_owner="hook",
                capture_owner_hook_url="https://localhost/owner",
                capture_owner_hook_secret="s" * 32,
                relay_url="https://localhost",
                relay_token="t" * 32,
            ),
            security=SecurityConfig(egress_proxy_url=f"http://127.0.0.1:{proxy.port}"),
        )
        # A name, and http, so that the proxy sees the path that was asked for.
        config.pam.capture_owner_hook_url = f"http://{_NAME}/owner"
        config.pam.relay_url = f"http://{_NAME}"
        with pytest.raises(asyncio.CancelledError):
            await asyncio.wait_for(pam_integration.run_pam_integration(config, registry), timeout=10)
    paths = sorted(request.split(" ")[1].removeprefix(f"http://{_NAME}") for request in proxy.requests)
    assert paths == ["/api/pam-events", "/api/pam-events", "/api/tunnels", "/owner"]


_REFUSED_SETTINGS = {
    "": "must use http or https",
    "proxy.example:3128": "must use http or https",
    "socks5://proxy.example:1080": "must use http or https",
    "http://:3128": "must include a host",
    "http://ops:hunter2@:3128": "must include a host",  # pragma: allowlist secret
    "http://ops:hunt@er2@proxy.example:3128": "must include a host",  # pragma: allowlist secret
    "http://proxy.example": "must include a port",
    "http://proxy.example:0": "must include a port",
    "http://proxy.example:65536": "valid port",
    "http://ops:hunter2": "valid port",
    "http://proxy.example:3128/path": "must not have a path",
    "http://proxy.example:3128?q": "must not have a path",
    "http://proxy.example:3128/#": "must not have a path",
    "http://proxy.example:3128\n": "must not contain",
    "http://ops:hunter2\\@proxy.example:3128": "must not contain",  # pragma: allowlist secret
    "http://ops:hunter2@169.254.169.254:3128": "host is not allowed",  # pragma: allowlist secret
    "http://[::ffff:169.254.169.254]:3128": "host is not allowed",
    "http://metadata.google.internal:80": "host is not allowed",
    "http://2852039166:80": "host is not allowed",
}


@pytest.mark.parametrize("setting", _REFUSED_SETTINGS)
def test_a_setting_that_is_not_an_http_proxy_refuses_startup(setting: str) -> None:
    with pytest.raises(ValueError, match=re.escape(_REFUSED_SETTINGS[setting])) as refused:
        config_from_mapping({"security": {"egress_proxy_url": setting}})
    assert "egress_proxy_url" in str(refused.value)
    assert "hunt" not in str(refused.value)
    assert "er2" not in str(refused.value)


@pytest.mark.parametrize(
    ("setting", "shown"),
    [
        (_SETTING, _SETTING),
        ("https://10.0.0.5:3129/", "https://10.0.0.5:3129/"),
        ("http://localhost:3128", "http://localhost:3128"),
        ("http://[::1]:3128", "http://[::1]:3128"),
        ("http://ops:hunter2@proxy.example:3128", "http://***@proxy.example:3128"),  # pragma: allowlist secret
        ("http://hunter2@proxy.example:3128", "http://***@proxy.example:3128"),
    ],
)
def test_the_setting_is_kept_whole_and_shown_without_credentials(setting: str, shown: str) -> None:
    config = config_from_mapping({"security": {"egress_proxy_url": setting}})
    assert config.security.egress_proxy_url == setting
    assert config.model_dump()["security"]["egress_proxy_url"] == shown
    assert json.loads(config.model_dump_json())["security"]["egress_proxy_url"] == shown
    route = EgressRoute(("127.0.0.1",), setting)
    if "hunter2" in setting:
        for text in (repr(config), str(config.security), repr(route)):
            assert "hunter2" not in text
    assert repr(shown) in repr(config.security)
