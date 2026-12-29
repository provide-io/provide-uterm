#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""One request from each webhook an operator can configure, as ``call(url, constructor options)``."""

from __future__ import annotations

import asyncio
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any

import jwt
import pytest

from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.bridge.hub import ext
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.discovery import NodeStatus, WebhookDiscoveryProvider
from provide.uterm.server.jwks import JwksClient
from provide.uterm.server.pam_integration import _create_relay_tunnel, _forward_to_relay
from provide.uterm.server.pam_owner_hook import HookError, call_capture_owner_hook
from provide.uterm.server.recording import WebhookRecordingStore

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

_CONTEXT = ext.PolicyContext(worker_id="w1")
_PRINCIPAL = Principal(subject_id="alice", roles=frozenset({"viewer"}))
_SESSION: Any = SimpleNamespace(session_id="s1")


async def _pam_owner(url: str, options: dict[str, Any]) -> None:
    config: Any = SimpleNamespace(
        capture_owner_hook_url=url, capture_owner_hook_secret="s" * 32, capture_owner_hook_timeout_s=2.0
    )
    with pytest.raises(HookError):  # the receiver's answer is not signed
        await call_capture_owner_hook(
            config, session_id="s1", username="u", tty=None, pid=1, start_ticks=None, ssh_keys=[], **options
        )


async def _jwks(url: str, options: dict[str, Any]) -> None:
    with pytest.raises(jwt.PyJWKClientConnectionError):  # the receiver's answer is no key set
        await asyncio.to_thread(JwksClient(url, **options).get_signing_key, "k1")


async def _telemetry(url: str, options: dict[str, Any]) -> None:
    sink = ext.WebhookTelemetrySink(url, **options)
    await sink.emit(ext.TelemetryEvent(event_type="t", worker_id="w1", timestamp=0.0))
    await sink.drain()


OPERATOR_WEBHOOKS: dict[str, Callable[[str, dict[str, Any]], Awaitable[Any]]] = {
    "authorization check": lambda url, options: WebhookAuthorizationProvider(url, **options).is_admin(_PRINCIPAL),
    "authorization capabilities": lambda url, options: WebhookAuthorizationProvider(url, **options).capabilities_for(
        _PRINCIPAL
    ),
    "authorization browser role": lambda url, options: WebhookAuthorizationProvider(
        url, **options
    ).resolve_browser_role(_PRINCIPAL, _SESSION),
    "identity provider": lambda url, options: WebhookIdentityProvider(url, **options).resolve_principal(
        SimpleNamespace(headers={}, cookies={})  # type: ignore[arg-type]
    ),
    "input policy": lambda url, options: ext.WebhookPolicyGate(url, **options).intercept_input("ls", _CONTEXT),
    "fan-out policy": lambda url, options: ext.WebhookFanOutPolicyGate(url, **options).intercept_fanout("ls", _CONTEXT),
    "behavioral audit": lambda url, options: ext.WebhookBehavioralAuditGate(url, **options).audit_connection(
        ext.ConnectionHeuristics(cps=1.0, jitter=0.0, timestamp=0.0), _CONTEXT, ext.BehavioralThresholds()
    ),
    "output policy": lambda url, options: ext.WebhookOutputPolicyGate(url, **options).get_redaction_rules(_CONTEXT),
    "telemetry": _telemetry,
    "recording write": lambda url, options: WebhookRecordingStore(url, **options).end_session("s1"),
    "recording read": lambda url, options: WebhookRecordingStore(url, **options).recording_meta("s1"),
    "discovery": lambda url, options: WebhookDiscoveryProvider(url, **options).announce(
        NodeStatus(node_id="n", active_sessions=0, worker_count=0, timestamp=0.0)
    ),
    "jwks": _jwks,
    "pam owner hook": _pam_owner,
    "pam event relay": lambda url, options: _forward_to_relay({}, url, "t", **options),
    "pam relay tunnel": lambda url, options: _create_relay_tunnel(url, "t", "s1", "d", **options),
}
