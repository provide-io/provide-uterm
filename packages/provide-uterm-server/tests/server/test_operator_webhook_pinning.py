#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every operator-configured webhook dials the address that was checked, not a second DNS answer."""

from __future__ import annotations

import asyncio
import socket
import time
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock, patch

import httpx2
import pytest

from provide.uterm.server import _http, webhooks
from provide.uterm.server._net import EgressRoute
from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.authorization import WebhookAuthorizationProvider
from provide.uterm.server.bridge.hub import ext
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.discovery import NodeStatus, WebhookDiscoveryProvider
from provide.uterm.server.pam_integration import _create_relay_tunnel, _forward_to_relay
from provide.uterm.server.pam_owner_hook import HookError, call_capture_owner_hook
from provide.uterm.server.recording import WebhookRecordingStore

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

_NAME = "rebind.example"
_CONTEXT = ext.PolicyContext(worker_id="w1")
_PRINCIPAL = Principal(subject_id="alice", roles=frozenset({"viewer"}))
_SESSION: Any = SimpleNamespace(session_id="s1")


async def _pam_owner(url: str) -> None:
    config: Any = SimpleNamespace(
        capture_owner_hook_url=url, capture_owner_hook_secret="s" * 32, capture_owner_hook_timeout_s=2.0
    )
    with pytest.raises(HookError):  # the receiver's answer is not signed
        await call_capture_owner_hook(
            config, session_id="s1", username="u", tty=None, pid=1, start_ticks=None, ssh_keys=[]
        )


_CALLERS: dict[str, Callable[[str], Awaitable[Any]]] = {
    "authorization check": lambda url: WebhookAuthorizationProvider(url).is_admin(_PRINCIPAL),
    "authorization capabilities": lambda url: WebhookAuthorizationProvider(url).capabilities_for(_PRINCIPAL),
    "authorization browser role": lambda url: WebhookAuthorizationProvider(url).resolve_browser_role(
        _PRINCIPAL, _SESSION
    ),
    "identity provider": lambda url: WebhookIdentityProvider(url).resolve_principal(
        SimpleNamespace(headers={}, cookies={})  # type: ignore[arg-type]
    ),
    "input policy": lambda url: ext.WebhookPolicyGate(url).intercept_input("ls", _CONTEXT),
    "fan-out policy": lambda url: ext.WebhookFanOutPolicyGate(url).intercept_fanout("ls", _CONTEXT),
    "behavioral audit": lambda url: ext.WebhookBehavioralAuditGate(url).audit_connection(
        ext.ConnectionHeuristics(cps=1.0, jitter=0.0, timestamp=0.0), _CONTEXT, ext.BehavioralThresholds()
    ),
    "output policy": lambda url: ext.WebhookOutputPolicyGate(url).get_redaction_rules(_CONTEXT),
    "telemetry": lambda url: ext.WebhookTelemetrySink(url).emit(
        ext.TelemetryEvent(event_type="t", worker_id="w1", timestamp=0.0)
    ),
    "recording write": lambda url: WebhookRecordingStore(url).end_session("s1"),
    "recording read": lambda url: WebhookRecordingStore(url).recording_meta("s1"),
    "discovery": lambda url: WebhookDiscoveryProvider(url).announce(
        NodeStatus(node_id="n", active_sessions=0, worker_count=0, timestamp=0.0)
    ),
    "pam owner hook": _pam_owner,
    "pam event relay": lambda url: _forward_to_relay({}, url, "t"),
    "pam relay tunnel": lambda url: _create_relay_tunnel(url, "t", "s1", "d"),
}


@pytest.mark.parametrize("caller", _CALLERS)
async def test_the_checked_address_is_dialled(caller: str, monkeypatch: pytest.MonkeyPatch) -> None:
    """The guard is told 127.0.0.1; by the time of the dial the name is something else."""
    requests: list[bytes] = []

    async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        requests.append(await reader.readuntil(b"\r\n\r\n"))
        writer.write(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
        await writer.drain()
        writer.close()

    real_getaddrinfo = socket.getaddrinfo

    def rebound(host: Any, *args: Any, **kwargs: Any) -> Any:
        if host in (_NAME, _NAME.encode()):
            raise socket.gaierror("rebound")
        return real_getaddrinfo(host, *args, **kwargs)

    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    # A proxy resolves the name itself, so one from the environment is not used either.
    monkeypatch.setenv("http_proxy", "http://127.0.0.1:1")
    monkeypatch.setenv("no_proxy", "")
    server = await asyncio.start_server(serve, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    with patch("socket.getaddrinfo", rebound):
        await asyncio.wait_for(_CALLERS[caller](f"http://{_NAME}:{port}/hook"), timeout=10)
    server.close()

    assert len(requests) == 1
    assert f"host: {_NAME}:{port}\r\n".encode() in requests[0].lower()


async def test_a_pooled_client_dials_nothing_it_was_not_told_about() -> None:
    async with _http.async_client(timeout=1.0, route=EgressRoute()) as client:
        with pytest.raises(httpx2.ConnectError, match="no address to dial"):
            await client.post("https://hook.example/")


async def test_delivery_gives_up_on_a_resolver_that_never_answers(monkeypatch: pytest.MonkeyPatch) -> None:
    async def hangs(_host: str) -> tuple[str, ...]:
        await asyncio.sleep(60)
        return ("93.184.216.34",)

    monkeypatch.setattr(webhooks, "_DELIVERY_DNS_TIMEOUT_S", 0.01)
    answer = webhooks._delivery_addresses("https://slow.example/", hangs, allow_loopback_destinations=False)
    assert await asyncio.wait_for(answer, timeout=5) == ()


async def test_registration_gives_up_on_a_resolver_that_never_answers(monkeypatch: pytest.MonkeyPatch) -> None:
    release = asyncio.Event()
    loop = asyncio.get_running_loop()
    stopped = {"value": False}

    def hangs(*_args: Any, **_kwargs: Any) -> Any:
        deadline = time.monotonic() + 3
        while not stopped["value"] and time.monotonic() < deadline:
            time.sleep(0.01)
        return []

    monkeypatch.setattr(webhooks, "_REGISTER_DNS_TIMEOUT_S", 0.05)
    monkeypatch.setattr("socket.getaddrinfo", hangs)
    # The server keeps serving while it waits.
    loop.call_later(0.01, release.set)
    registration = asyncio.create_task(webhooks.WebhookManager().register("s1", "https://slow.example/"))
    await asyncio.wait_for(release.wait(), timeout=5)
    assert not registration.done()
    try:
        with pytest.raises(ValueError, match="could not be resolved"):
            await asyncio.wait_for(registration, timeout=5)
    finally:
        stopped["value"] = True
