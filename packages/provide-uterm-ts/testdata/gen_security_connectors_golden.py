#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a connector may be told to do.

Whoever creates a session chooses its connector configuration, so everything
here is attacker-chosen input to a process that holds the server's own network
position and files.

* ``egress_zone_ids``: whether the always-on metadata block (``permissive``)
  and the internal-address block (``strict``) refuse an IPv6 literal carrying a
  zone id. The zone names an interface, not another destination.
* ``ssh_credentials``: what an SSH session authenticates with when the server's
  own user has a default key in ``~/.ssh`` (``server-default``) and an ssh-agent.
  ``keys`` names the public keys offered; neither the agent nor Kerberos may be
  asked, whatever the session configures.
* ``vnc_upstream``: which address the human VNC relay dials for a caller of
  ``tenant`` naming ``target_id``. Another tenant's target is absent, the
  connector egress guard runs before the dial, and the dial goes to an address
  the guard saw (``dialled``) rather than to the name again.
* ``gui_attach``: which sockets ``POST /worker/{id}/gui/attach`` opens, in order,
  for the targets and the resolver of ``vnc_upstream``. The host is resolved once
  and only the checked addresses are dialled. Every dial here is refused, so 502
  is a target that would have been attached.
* ``gui_lease``: what a caller gets from each route that reads (``screenshot``)
  or drives (``click``, ``type``, ``key``, ``drag``) the console under a lease
  held by ``acquired_by``. A null ``acquired_by`` is a lease taken without a
  principal, and otherwise the holder's tenant (empty for none), a slash and their
  subject; a null ``caller`` is a request without one, and any other is of acme.
* ``webhook_delivery``: which sockets one webhook delivery opens, in order. The
  host is resolved once, to ``resolved``; every address must pass the guard, and
  only those are dialled, the next one when a connection is refused
  (``unreachable``). ``host_header`` and ``server_name`` (TLS name indication and
  certificate check, null for http) stay those of the registered URL. A
  ``resolved`` of null is a resolver that never answers.
* ``operator_webhooks``: the same for the webhooks an operator configures, for the
  issuer's key set (``jwks``) and for the manager's ``spawn_policy``. Every
  one of ``kinds`` opens exactly these sockets. Internal addresses are allowed
  here; a metadata address never is.
* ``webhook_dns_timeouts``: how many seconds a webhook waits for its resolver
  before it gives up: at registration, at each delivery, and in the guard of the
  operator-configured webhooks.
* ``session_private_block``: the ``block_private_connector_targets`` a connector
  is given (``effective``), by the server's setting and the session's own
  (``session``, null when it says nothing). A session can only make it stricter.
* ``egress_proxy``: where one webhook request goes, by target, by
  ``security.egress_proxy_url`` (null when unset) and by whether a loopback
  target is permitted. ``session`` is a session webhook, ``operator`` one that
  an operator configures, for which loopback always is. ``outcome`` is
  ``refused`` (nothing is dialled), ``direct`` to exactly ``addresses`` in that
  order, or ``proxy``: sent to the proxy, as ``request`` (``CONNECT`` for https,
  absolute-form for http) naming ``authority``. ``resolver`` is what DNS says;
  with a proxy, only the proxy's own name may be asked.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_security_connectors_golden.py
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import os
import socket
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

import asyncssh
import httpcore2
import httpx2
import jwt
from fastapi import APIRouter
from fastapi.responses import JSONResponse
from fastapi.routing import APIRoute

from provide.uterm.manager.ext import WebhookAgentSpawnPolicyGate
from provide.uterm.server import _http, egress, webhooks
from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.bridge.hub import TermHub, ext
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes.rest_gui import register_gui_routes
from provide.uterm.server.connectors.ssh import SshSessionConnector
from provide.uterm.server.discovery import NodeStatus, WebhookDiscoveryProvider
from provide.uterm.server.graphical_targets import GraphicalTargetDefinition, InMemoryGraphicalTargetRegistry
from provide.uterm.server.gui_session import MemoryGraphicalSession
from provide.uterm.server.jwks import JwksClient
from provide.uterm.server.models import RecordingConfig, SessionDefinition
from provide.uterm.server.pam_owner_hook import HookError, call_capture_owner_hook
from provide.uterm.server.recording import WebhookRecordingStore
from provide.uterm.server.runtime import HostedSessionRuntime
from provide.uterm.server.vnc_upstream import make_vnc_upstream_factory
from provide.uterm.server.webhooks import WebhookConfig, WebhookManager

OUT = Path(__file__).with_name("security_connectors_golden.json")

ZONED_ADDRESSES = [
    "fd00:ec2::254",
    "fd00:ec2::254%1",
    "fd00:ec2::254%eth0",
    "FD00:EC2:0::254%lo",
    "::ffff:169.254.169.254%1",
    "64:ff9b::169.254.169.254%1",
    "fd00:ec2::253%1",
    "fe80::1%1",
    "2001:4860:4860::8888%1",
]


def _blocked(address: str, *, block_private: bool) -> bool:
    try:
        egress.assert_ip_allowed(address, block_private=block_private)
    except egress.EgressBlockedError:
        return True
    return False


def _zone_case(address: str) -> dict[str, Any]:
    return {
        "address": address,
        "permissive_blocked": _blocked(address, block_private=False),
        "strict_blocked": _blocked(address, block_private=True),
    }


RESOLVER = {
    "console.acme.example": ["93.184.216.34"],
    "rebound.acme.example": ["93.184.216.34", "169.254.169.254"],
    "two.acme.example": ["93.184.216.34", "93.184.216.36"],
    "inside.acme.example": ["10.0.0.7"],
    "nowhere.acme.example": [],
}

VNC_TARGETS = [
    {"target_id": "acme-public", "tenant_id": "acme", "protocol": "rfb", "endpoint": "console.acme.example:5900"},
    {"target_id": "acme-two", "tenant_id": "acme", "protocol": "rfb", "endpoint": "two.acme.example:5900"},
    {"target_id": "acme-inside", "tenant_id": "acme", "protocol": "rfb", "endpoint": "inside.acme.example:5901"},
    {"target_id": "acme-metadata", "tenant_id": "acme", "protocol": "rfb", "endpoint": "169.254.169.254:80"},
    {"target_id": "acme-rebound", "tenant_id": "acme", "protocol": "rfb", "endpoint": "rebound.acme.example:5900"},
    {"target_id": "acme-nowhere", "tenant_id": "acme", "protocol": "rfb", "endpoint": "nowhere.acme.example:5900"},
    {"target_id": "acme-memory", "tenant_id": "acme", "protocol": "memory"},
    {"target_id": "globex-public", "tenant_id": "globex", "protocol": "rfb", "endpoint": "93.184.216.35:5900"},
]

# (tenant, target id, block_private).
VNC_CALLS: list[tuple[str | None, str | None, bool]] = [
    ("acme", "acme-public", False),
    ("acme", "acme-public", True),
    ("acme", "globex-public", False),
    ("globex", "globex-public", False),
    ("globex", "acme-public", False),
    ("", "acme-public", False),
    (None, "acme-public", False),
    ("acme", None, False),
    ("acme", "missing", False),
    ("acme", "acme-memory", False),
    ("acme", "acme-metadata", False),
    ("acme", "acme-rebound", False),
    ("acme", "acme-nowhere", False),
    ("acme", "acme-inside", False),
    ("acme", "acme-inside", True),
]


async def _vnc_case(tenant: str | None, target_id: str | None, block_private: bool) -> dict[str, Any]:
    registry = InMemoryGraphicalTargetRegistry()
    for target in VNC_TARGETS:
        registry.add_static(GraphicalTargetDefinition(**target))
    dialled: list[str] = []

    async def resolve(host: str) -> tuple[str, ...]:
        return tuple(RESOLVER[host])

    def connect(address: tuple[str, int], _timeout: float) -> socket.socket:
        dialled.append(f"{address[0]}:{address[1]}")
        return mock.MagicMock(spec=socket.socket)

    factory = make_vnc_upstream_factory(registry, block_private=block_private, create_connection=connect)
    with mock.patch.object(egress, "_resolve_host", resolve):
        streams = await factory("worker", target_id, tenant)
    assert (streams is None) == (not dialled)
    return {
        "tenant": tenant,
        "target_id": target_id,
        "block_private": block_private,
        "dialled": dialled[0] if dialled else None,
    }


def _gui_endpoint(hub: Any, name: str) -> Any:
    router = APIRouter()
    register_gui_routes(hub, router)
    return next(r.endpoint for r in router.routes if isinstance(r, APIRoute) and r.path.endswith(f"/gui/{name}"))


async def _gui_attach_case(target_id: str, block_private: bool) -> dict[str, Any]:
    registry = InMemoryGraphicalTargetRegistry()
    for target in VNC_TARGETS:
        registry.add_static(GraphicalTargetDefinition(**target))
    dialled: list[str] = []

    async def resolve(host: str) -> tuple[str, ...]:
        return tuple(RESOLVER[host])

    def connect(address: tuple[str, int], _timeout: float) -> socket.socket:
        dialled.append(f"{address[0]}:{address[1]}")
        raise ConnectionRefusedError("refused")

    request: Any = mock.Mock()
    request.state.uterm_principal = mock.Mock(tenant_id="acme")
    request.app.state.uterm_authz.has_capability = mock.AsyncMock(return_value=True)
    request.app.state.uterm_graphical_targets = registry
    request.app.state.uterm_config.security.block_private_connector_targets = block_private
    request.headers = {"content-type": "application/json"}
    request.body = mock.AsyncMock(return_value=json.dumps({"target_id": target_id}).encode())
    with (
        mock.patch.object(egress, "_resolve_host", resolve),
        mock.patch.object(socket, "create_connection", connect),
    ):
        answer = await _gui_endpoint(TermHub(), "attach")(request, "w1")
    return {
        "target_id": target_id,
        "block_private": block_private,
        "status": answer.status_code if isinstance(answer, JSONResponse) else 200,
        "dialled": dialled,
    }


GUI_ATTACHES: list[tuple[str, bool]] = [
    ("acme-public", False),
    ("acme-two", False),
    ("acme-inside", False),
    ("acme-inside", True),
    ("acme-metadata", False),
    ("acme-rebound", False),
    ("acme-nowhere", False),
    ("acme-memory", False),
    ("globex-public", False),
]
# (acquired_by, caller).
GUI_LEASES: list[tuple[str | None, str | None]] = [
    ("acme/alice", "alice"),
    ("acme/alice", "bob"),
    ("acme/alice", None),
    ("globex/alice", "alice"),
    ("/alice", "alice"),
    (None, "bob"),
]


async def _gui_lease_case(acquired_by: str | None, caller: str | None) -> dict[str, Any]:
    hub: Any = mock.Mock()
    hub.get_rest_session = mock.AsyncMock(return_value=mock.Mock(acquired_by=acquired_by, lease_expires_at=0.0))
    hub.registry.get.return_value.graphical_session = MemoryGraphicalSession(2, 2)
    request: Any = mock.Mock()
    request.state.uterm_principal = None if caller is None else mock.Mock(subject_id=caller, tenant_id="acme")
    request.headers = {"content-type": "application/json"}
    request.body = mock.AsyncMock(return_value=b"{}")
    status: dict[str, int] = {}
    for route in ("screenshot", "click", "type", "key", "drag"):
        answer = await _gui_endpoint(hub, route)(request, "w1", "h1")
        status[route] = answer.status_code if isinstance(answer, JSONResponse) else 200
    return {"acquired_by": acquired_by, "caller": caller, "status": status}


# (name, configured password, names of the configured keys).
SSH_CREDENTIALS: list[tuple[str, str | None, list[str]]] = [
    ("nothing configured", None, []),
    ("a password", "session-password", []),  # pragma: allowlist secret
    ("one key", None, ["session-a"]),
    ("two keys and a password", "session-password", ["session-a", "session-b"]),  # pragma: allowlist secret
]


async def _ssh_case(name: str, password: str | None, key_names: list[str]) -> dict[str, Any]:
    keys = {key: asyncssh.generate_private_key("ssh-ed25519") for key in ("server-default", "session-a", "session-b")}
    named = {key.public_data: key_name for key_name, key in keys.items()}
    config: dict[str, Any] = {"host": "upstream.invalid", "insecure_no_host_check": True}
    if password is not None:
        config["password"] = password
    if key_names:
        config["client_keys"] = [keys[key].export_private_key().decode() for key in key_names]
    connect = mock.AsyncMock(side_effect=ConnectionRefusedError)
    with tempfile.TemporaryDirectory() as home:
        directory = Path(home) / ".ssh"
        directory.mkdir()
        (directory / "id_ed25519").write_bytes(keys["server-default"].export_private_key())
        with (
            mock.patch.dict(os.environ, {"HOME": home, "SSH_AUTH_SOCK": str(Path(home) / "agent")}),
            mock.patch("asyncssh.connect", connect),
        ):
            try:
                await SshSessionConnector("sess-1", "Demo", config).start()
            except ConnectionRefusedError:
                pass
            # What asyncssh itself makes of the arguments, ambient state and all.
            options = asyncssh.SSHClientConnectionOptions(**connect.call_args.kwargs)
    return {
        "name": name,
        "password": password,
        "client_keys": key_names,
        "offered": {
            "password": options.password,
            "keys": [named[pair.public_data] for pair in options.client_keys or []],
            "agent": bool(options.agent_path),
            "kerberos": bool(options.gss_host),
        },
    }


# (name, url, resolved, unreachable).
WEBHOOK_DELIVERIES: list[tuple[str, str, list[str] | None, list[str]]] = [
    ("a name", "https://hook.example/in", ["93.184.216.34"], []),
    ("a port, path and query", "https://hook.example:8443/in?a=b", ["93.184.216.34"], []),
    ("plain http", "http://hook.example/in", ["93.184.216.34"], []),
    ("an ipv6 address", "https://hook.example/in", ["2606:2800:220:1::1"], []),
    ("the first is unreachable", "https://hook.example/in", ["93.184.216.34", "93.184.216.35"], ["93.184.216.34"]),
    ("a literal is not resolved", "https://93.184.216.34/in", [], []),
    ("one address is internal", "https://hook.example/in", ["93.184.216.34", "10.0.0.1"], []),
    ("a metadata address", "https://hook.example/in", ["169.254.169.254"], []),
    ("no address", "https://hook.example/in", [], []),
    ("the resolver never answers", "https://hook.example/in", None, []),
]


class _Dialler:
    """Stands in for the network: records each connection, refusing some."""

    def __init__(self, unreachable: list[str]) -> None:
        self.unreachable = unreachable
        self.dials: list[dict[str, Any]] = []

    def patched(self) -> Any:
        async def dial(_transport: Any, request: httpx2.Request) -> httpx2.Response:
            secure = request.url.scheme == "https"
            self.dials.append(
                {
                    "address": request.url.host,
                    "port": request.url.port or (443 if secure else 80),
                    "host_header": request.headers["host"],
                    "server_name": request.extensions["sni_hostname"] if secure else None,
                }
            )
            if request.url.host in self.unreachable:
                raise httpx2.ConnectError("refused")
            return httpx2.Response(200, json={})

        return mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", dial)


async def _delivery_case(name: str, url: str, resolved: list[str] | None, unreachable: list[str]) -> dict[str, Any]:
    async def resolver(_host: str) -> tuple[str, ...]:
        if resolved is None:
            await asyncio.sleep(3600)
        return tuple(resolved or ())

    dialler = _Dialler(unreachable)
    manager = WebhookManager(resolver=resolver)
    with dialler.patched(), mock.patch.object(webhooks, "_DELIVERY_DNS_TIMEOUT_S", 0.05):
        await manager._deliver(WebhookConfig("wh1", "s1", url, None, None, None), {"type": "snapshot"})
    return {"name": name, "url": url, "resolved": resolved, "unreachable": unreachable, "dials": dialler.dials}


OPERATOR_WEBHOOKS: list[tuple[str, str, list[str], list[str]]] = [
    ("a public address", "https://ops.example:8443/in", ["93.184.216.34"], []),
    ("an internal address", "https://ops.example/in", ["10.0.0.1"], []),
    ("the first is unreachable", "https://ops.example/in", ["10.0.0.1", "10.0.0.2"], ["10.0.0.1"]),
    ("one address is metadata", "https://ops.example/in", ["93.184.216.34", "169.254.169.254"], []),
    ("no address", "https://ops.example/in", [], []),
]


async def _telemetry(url: str) -> None:
    sink = ext.WebhookTelemetrySink(url)
    await sink.emit(ext.TelemetryEvent(event_type="t", worker_id="w1", timestamp=0.0))
    await sink.drain()


async def _pam_owner(url: str) -> None:
    config: Any = mock.Mock(
        capture_owner_hook_url=url, capture_owner_hook_secret="s" * 32, capture_owner_hook_timeout_s=2.0
    )
    with contextlib.suppress(HookError):
        await call_capture_owner_hook(
            config, session_id="s1", username="u", tty=None, pid=1, start_ticks=None, ssh_keys=[]
        )


async def _jwks(url: str) -> None:
    with contextlib.suppress(jwt.PyJWKClientError):
        await asyncio.to_thread(JwksClient(url).get_signing_key, "k1")


_CONTEXT = ext.PolicyContext(worker_id="w1")
_PRINCIPAL = Principal(subject_id="alice", roles=frozenset({"viewer"}))
_HEURISTICS = ext.ConnectionHeuristics(cps=1.0, jitter=0.0, timestamp=0.0)
OPERATOR_CALLS: dict[str, Any] = {
    "authorization": lambda url: WebhookAuthorizationProvider(url).is_admin(_PRINCIPAL),
    "behavioral_audit": lambda url: ext.WebhookBehavioralAuditGate(url).audit_connection(
        _HEURISTICS, _CONTEXT, ext.BehavioralThresholds()
    ),
    "discovery": lambda url: WebhookDiscoveryProvider(url).announce(
        NodeStatus(node_id="n", active_sessions=0, worker_count=0, timestamp=0.0)
    ),
    "fanout_policy": lambda url: ext.WebhookFanOutPolicyGate(url).intercept_fanout("ls", _CONTEXT),
    "identity_provider": lambda url: WebhookIdentityProvider(url).resolve_principal(mock.Mock(headers={}, cookies={})),
    "jwks": _jwks,
    "input_policy": lambda url: ext.WebhookPolicyGate(url).intercept_input("ls", _CONTEXT),
    "output_policy": lambda url: ext.WebhookOutputPolicyGate(url).get_redaction_rules(_CONTEXT),
    "pam_owner": _pam_owner,
    "recording": lambda url: WebhookRecordingStore(url).end_session("s1"),
    "spawn_policy": lambda url: WebhookAgentSpawnPolicyGate(url).intercept_spawn("a1", "agent.yaml", {}),
    "telemetry": _telemetry,
}


async def _operator_case(name: str, url: str, resolved: list[str], unreachable: list[str]) -> dict[str, Any]:
    recorded: list[list[dict[str, Any]]] = []
    for call in OPERATOR_CALLS.values():
        dialler = _Dialler(unreachable)
        with (
            dialler.patched(),
            mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=tuple(resolved))),
        ):
            await call(url)
        recorded.append(dialler.dials)
    if any(dials != recorded[0] for dials in recorded):
        raise AssertionError(f"{name}: the operator webhooks disagree: {recorded}")
    return {
        "name": name,
        "kinds": sorted(OPERATOR_CALLS),
        "url": url,
        "resolved": resolved,
        "unreachable": unreachable,
        "dials": recorded[0],
    }


PROXY_SETTING = "http://proxy.example:3128"
PROXY_RESOLVER: dict[str, list[str]] = {
    "proxy.example": ["10.9.9.9"],
    "hook.example": ["93.184.216.34"],
    "internal.example": ["10.0.0.1"],
    "metadata.example": ["169.254.169.254"],
    "localhost": ["127.0.0.1", "::1"],
    "app.localhost": ["127.0.0.1", "::1"],
}
PROXY_TARGETS = [
    "https://hook.example/in",
    "https://hook.example:8443/in",
    "https://HOOK.example/in",
    "http://hook.example/in",
    "http://hook.example:8080/in",
    "http://[2606:2800:220:1::1]:8080/in",
    # Only the proxy can tell what these are.
    "https://internal.example/in",
    "https://metadata.example/in",
    "https://unknown.example/in",
    "https://93.184.216.34/in",
    "https://[2606:2800:220:1::1]/in",
    "https://10.0.0.1/in",
    "https://[::ffff:10.0.0.1]/in",
    "https://169.254.169.254/in",
    "https://169.254.169.254./in",
    "https://[::ffff:169.254.169.254]/in",
    "https://[64:ff9b::169.254.169.254]/in",
    "https://[fd00:ec2::254%251]/in",
    "https://metadata.google.internal/in",
    "https://2852039166/in",
    "https://0xa9fea9fe/in",
    "https://169.254.43518/in",
    "http://localhost:9000/in",
    "http://app.localhost:9000/in",
    "http://127.0.0.1:9000/in",
    "http://[::1]:9000/in",
    "http://0.0.0.0:9000/in",
]


class _Wire:
    """Stands in for TCP: refuses every connection but the proxy's, whose first request it keeps."""

    def __init__(self) -> None:
        self.dialled: list[str] = []
        self.proxied: list[bytes] = []

    async def connect_tcp(self, _backend: Any, host: str, port: int, **_options: Any) -> Any:
        if port != 3128:
            self.dialled.append(host)
            raise httpcore2.ConnectError("refused")
        if host not in PROXY_RESOLVER["proxy.example"]:
            raise AssertionError(f"the proxy was dialled at {host}")
        wire = self

        class Stream(httpcore2.AsyncMockStream):
            async def write(self, buffer: bytes, timeout: float | None = None) -> None:
                wire.proxied.append(buffer)

        return Stream([b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n"])


async def _proxy_case(target: str, proxy: str | None, kind: str, *, loopback: bool) -> dict[str, Any]:
    wire = _Wire()
    asked: list[str] = []

    async def resolve(host: str) -> tuple[str, ...]:
        asked.append(host)
        if host not in PROXY_RESOLVER:
            raise socket.gaierror(f"{host} does not resolve")
        return tuple(PROXY_RESOLVER[host])

    async def connect(backend: Any, host: str, port: int, **options: Any) -> Any:
        return await wire.connect_tcp(backend, host, port, **options)

    refused: list[str] = []
    with (
        mock.patch.object(egress, "_resolve_cached", resolve),
        mock.patch.object(httpcore2.AnyIOBackend, "connect_tcp", connect),
        mock.patch.object(webhooks, "_RETRY_DELAYS", ()),
    ):
        if kind == "session":
            manager = WebhookManager(
                resolver=resolve,
                allow_loopback_destinations=loopback,
                egress_proxy_url=proxy,
                on_metric=lambda name, _value: refused.append(name),
            )
            await manager._deliver(WebhookConfig("wh1", "s1", target, None, None, None), {"type": "snapshot"})
        else:
            try:
                route = await egress.assert_webhook_target_allowed(target, egress_proxy_url=proxy)
            except egress.EgressBlockedError:
                refused.append("webhook_delivery_blocked_total")
            else:
                async with _http.async_client(timeout=1.0, route=route) as client:
                    with contextlib.suppress(httpx2.HTTPError):
                        await client.post(target)
    if proxy is not None and set(asked) - {"proxy.example"}:
        raise AssertionError(f"{target}: resolved {asked} behind a proxy")
    row = {"kind": kind, "target": target, "proxy": proxy, "loopback_permitted": loopback}
    if "webhook_delivery_blocked_total" in refused:
        if wire.dialled or wire.proxied:
            raise AssertionError(f"{target}: refused, and dialled")
        return {**row, "outcome": "refused"}
    if not wire.proxied:
        return {**row, "outcome": "direct", "addresses": wire.dialled}
    if wire.dialled:
        raise AssertionError(f"{target}: dialled {wire.dialled} beside the proxy")
    method, named, _version = wire.proxied[0].split(b"\r\n")[0].decode().split(" ")
    if method == "CONNECT":
        return {**row, "outcome": "proxy", "request": "CONNECT", "authority": named}
    return {**row, "outcome": "proxy", "request": "absolute-form", "authority": named.split("/")[2]}


async def _proxy_cases() -> list[dict[str, Any]]:
    return [
        await _proxy_case(target, proxy, kind, loopback=loopback)
        for target in PROXY_TARGETS
        for proxy in (None, PROXY_SETTING)
        for kind, loopback in (("session", False), ("session", True), ("operator", True))
    ]


def _private_block_case(connector_type: str, server: bool, session: bool | None) -> dict[str, Any]:
    stored = {} if session is None else {"block_private_connector_targets": session}
    definition = SessionDefinition(
        session_id="s1", display_name="s1", connector_type=connector_type, connector_config=stored
    )
    runtime = HostedSessionRuntime(
        definition,
        public_base_url="http://127.0.0.1:9",
        recording=RecordingConfig(),
        block_private_connector_targets=server,
    )
    effective = runtime._effective_connector_config(stored)["block_private_connector_targets"]
    return {"connector_type": connector_type, "server": server, "session": session, "effective": effective}


def main() -> None:
    corpus = {
        "egress_zone_ids": [_zone_case(address) for address in ZONED_ADDRESSES],
        "ssh_credentials": [asyncio.run(_ssh_case(*case)) for case in SSH_CREDENTIALS],
        "vnc_upstream": {
            "resolver": RESOLVER,
            "targets": VNC_TARGETS,
            "cases": [asyncio.run(_vnc_case(*call)) for call in VNC_CALLS],
        },
        "gui_attach": [asyncio.run(_gui_attach_case(*case)) for case in GUI_ATTACHES],
        "gui_lease": [asyncio.run(_gui_lease_case(*case)) for case in GUI_LEASES],
        "operator_webhooks": [asyncio.run(_operator_case(*case)) for case in OPERATOR_WEBHOOKS],
        "webhook_dns_timeouts": {
            "registration_s": webhooks._REGISTER_DNS_TIMEOUT_S,
            "delivery_s": webhooks._DELIVERY_DNS_TIMEOUT_S,
            "operator_guard_s": egress._EGRESS_RESOLVE_TIMEOUT_S,
        },
        "egress_proxy": {"resolver": PROXY_RESOLVER, "cases": asyncio.run(_proxy_cases())},
        "session_private_block": [
            _private_block_case(connector_type, server, session)
            for connector_type in ("ssh", "telnet", "websocket")
            for server in (False, True)
            for session in (None, False, True)
        ],
        "webhook_delivery": [asyncio.run(_delivery_case(*case)) for case in WEBHOOK_DELIVERIES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
