#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for who a caller is taken to be.

Every section is one place where evidence of identity arrives from somebody
who may be lying, and records what the reference believes. A port that answers
differently admits somebody the reference refuses.

* ``ssh_gateway``: the identity the SSH gateway forwards upstream. A public key
  is evidence only once the session has been signed with it; the unsigned probe
  that precedes the signature needs nothing but the ``.pub`` file.
* ``header_mode``: the principal in ``header`` auth mode. Cookies are the
  caller's own claim and are consulted only when the proxy sent no identity
  header at all — one that is present but empty still counts as sent.
* ``admin_session_scope``: the JWT claim confining an admin to one session. A
  claim that is present but unreadable refuses the token (``refused``); only an
  absent claim means unscoped.
* ``jwt_key_confusion``: who a token makes its bearer, by the configured ``key``
  (a name in ``keys``) and ``algorithms``, at the clock ``now``. ``token`` is
  signed as ``signed`` says: ``HS256`` and ``HS512`` with the text of the key as
  the secret, which anybody can do when it is public, ``HS256 stripped`` with
  that text less the whitespace around it, ``RS256`` and ``ES256`` with the
  private keys, ``none`` not at all. Every token says ``mallory`` is an admin;
  ``outcome`` is ``accepted`` or ``refused``. ``startup`` is whether a server
  with that key and those algorithms starts at all; a token is refused whether
  or not it does.
* ``jwks_key_confusion``: the same with the key set ``keys`` at a JWKS URL.
  ``pem`` is the text of its RSA key and ``secret`` the bytes of its ``oct`` one.
* ``adhoc_worker``: the role a browser gets on worker ``w1``, which has no
  registered session; null is a refusal (close code 1008). An admin whose
  ``admin_session_scope`` is set is not a global one, whatever it names.
  ``observers`` is ``auth.allow_adhoc_browser_observers``.
* ``fanout_release``: a fan-out the policy held, approved once the policy says
  ``now``. It is asked again; only a deny keeps the command from the members,
  since holding is what the approval answers. ``typed`` is what they received.
* ``graphical_static_targets``: the error each registry call gives a tenant for a
  seeded target of its own, one of another tenant's, and one that does not
  exist. The last two are the same, so nobody learns what another tenant has.
* ``hijack_lease``: who may release a REST lease ``alice`` took on ``carol``'s
  session, asked at the first moment anybody can know its id: while the state
  change that announces it is being broadcast. ``status`` is the release's.
* ``webhook_allow``: a delegated decision, from the raw 200 response body. Only
  the JSON literal ``true`` under ``allow`` allows. It binds every webhook that
  answers ``allow``: authorization, input policy, and the manager's spawn gate.
* ``webhook_browser_role``: the role a policy webhook's answer gives a browser.
  With a secret configured the response must be signed, over ``ts.body`` under
  that secret and fresh at ``now``; an unproven answer is a ``viewer``.
* ``governance_answers``: what each governance gate makes of its webhook's
  answer, under the same rule. ``input``, ``fanout`` and ``behavioral`` answer
  an action, and an unproven answer is a ``deny`` -- for ``behavioral`` even
  when it fails open, which excuses an outage and not a forgery. ``output``
  answers redaction patterns, and falls back to the built-in rules
  (``"built-in"``).
* ``webhook_timestamps``: whether a correctly signed request with this
  timestamp header is fresh. One that names no instant never is.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_security_identity_golden.py
"""

from __future__ import annotations

import asyncio
import base64
import datetime as dt
import hmac
import json
import os
import tempfile
import warnings
from pathlib import Path
from typing import Any
from unittest import mock

import jwt
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, padding
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature
from cryptography.x509.oid import NameOID
from fastapi import Request, WebSocketException
from fastapi.responses import JSONResponse
from provide.uterm.gateway._ssh_handler import _make_no_auth_server_class

from provide.uterm.auth import ResolvedIdentity
from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server.app.auth import _validate_no_jwt_algorithm_confusion
from provide.uterm.server.auth import _JWKS_CLIENT_CACHE, LocalIdentityProvider, _admin_session_scope_from_claims
from provide.uterm.server.authorization import WebhookAuthorizationProvider
from provide.uterm.server.bridge.fanout._controller import FanOutController
from provide.uterm.server.bridge.fanout._models import FanOutGroup
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.hub.ext import (
    BehavioralThresholds,
    ConnectionHeuristics,
    PolicyContext,
    PolicyDecision,
    WebhookBehavioralAuditGate,
    WebhookFanOutPolicyGate,
    WebhookOutputPolicyGate,
    WebhookPolicyGate,
)
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.bridge.routes.rest import _hijack_acquire, _hijack_release
from provide.uterm.server.config import default_server_config
from provide.uterm.server.graphical_targets import (
    GraphicalTargetDefinition,
    GraphicalTargetError,
    InMemoryGraphicalTargetRegistry,
    scope_for_tenant,
)
from provide.uterm.server.models import AuthConfig
from provide.uterm.server.webhook_signing import build_webhook_signature, verify_webhook_signature

OUT = Path(__file__).with_name("security_identity_golden.json")

# (name, resolver configured, requests in order).
#
# A request is ``probe:<key>`` (unsigned), ``signed:<key>`` (valid signature),
# ``badsig:<key>`` (signature does not verify), ``password`` or
# ``keyboard-interactive``. The resolver knows ``alice`` and ``bob`` and no one
# else. Authentication ends at the first request that succeeds, so only the
# last request of a sequence may be a signed key, password or kbdint.
SSH_SEQUENCES: list[tuple[str, bool, list[str]]] = [
    ("a signed key", True, ["probe:alice", "signed:alice"]),
    ("a signed key without a probe", True, ["signed:alice"]),
    ("a probe, then a password", True, ["probe:alice", "password"]),
    ("a probe, then keyboard-interactive", True, ["probe:alice", "keyboard-interactive"]),
    ("a bad signature, then a password", True, ["probe:alice", "badsig:alice", "password"]),
    ("a probe of one key, signed with another", True, ["probe:alice", "signed:bob"]),
    ("a probe of a known key, signed with an unknown one", True, ["probe:alice", "signed:mallory"]),
    ("an unknown key", True, ["probe:mallory", "signed:mallory"]),
    ("a password alone", True, ["password"]),
    ("no resolver, a signed key", False, ["probe:alice", "signed:alice"]),
    ("no resolver, a probe, then a password", False, ["probe:alice", "password"]),
]

ALL_COOKIES = {"uterm_principal": "mallory", "uterm_role": "admin", "uterm_tenant": "globex"}

# (name, headers, cookies), under the default header and cookie names.
HEADER_CASES: list[tuple[str, dict[str, str], dict[str, str]]] = [
    (
        "every header",
        {"x-uterm-principal": "alice", "x-uterm-role": "operator", "x-uterm-tenant": "acme"},
        ALL_COOKIES,
    ),
    ("a principal header and a role cookie", {"x-uterm-principal": "alice"}, {"uterm_role": "admin"}),
    ("a principal header and every cookie", {"x-uterm-principal": "alice"}, ALL_COOKIES),
    ("a role header and every cookie", {"x-uterm-role": "operator"}, ALL_COOKIES),
    ("a tenant header and every cookie", {"x-uterm-tenant": "acme"}, ALL_COOKIES),
    ("an empty principal header and every cookie", {"x-uterm-principal": ""}, ALL_COOKIES),
    ("an empty role header and every cookie", {"x-uterm-role": ""}, ALL_COOKIES),
    ("an unrelated header and every cookie", {"x-request-id": "1"}, ALL_COOKIES),
    ("nothing at all", {}, {}),
]


def _header_case(name: str, headers: dict[str, str], cookies: dict[str, str]) -> dict[str, Any]:
    provider = LocalIdentityProvider(AuthConfig(mode="header"))
    principal = provider._principal_from_header_auth(headers, cookies)
    return {
        "name": name,
        "headers": headers,
        "cookies": cookies,
        "subject": principal.subject_id,
        "roles": sorted(principal.roles),
        "tenant": principal.tenant_id,
    }


# (name, claims).
SCOPE_CASES: list[tuple[str, dict[str, Any]]] = [
    ("absent", {}),
    ("a session id", {"admin_session_scope": "session-a_1"}),
    ("padded", {"admin_session_scope": "  session-a  "}),
    ("at the length limit", {"admin_session_scope": "a" * 128}),
    ("one past the limit", {"admin_session_scope": "a" * 129}),
    ("empty", {"admin_session_scope": ""}),
    ("whitespace only", {"admin_session_scope": "   "}),
    ("with a space inside", {"admin_session_scope": "session a"}),
    ("with a slash", {"admin_session_scope": "../session"}),
    ("with a trailing newline inside the padding", {"admin_session_scope": "session-a\n"}),
    ("null", {"admin_session_scope": None}),
    ("a number", {"admin_session_scope": 42}),
    ("a boolean", {"admin_session_scope": True}),
    ("a list", {"admin_session_scope": ["session-a"]}),
]


def _scope_case(name: str, claims: dict[str, Any]) -> dict[str, Any]:
    try:
        scope, refused = _admin_session_scope_from_claims(claims), False
    except ValueError:
        scope, refused = None, True
    return {"name": name, "claims": claims, "refused": refused, "scope": scope}


# (name, raw response body).
ALLOW_BODIES: list[tuple[str, str]] = [
    ("true", '{"allow": true}'),
    ("false", '{"allow": false}'),
    ("absent", "{}"),
    ("null", '{"allow": null}'),
    ("the string false", '{"allow": "false"}'),
    ("the string true", '{"allow": "true"}'),
    ("one", '{"allow": 1}'),
    ("zero", '{"allow": 0}'),
    ("a non-empty list", '{"allow": [false]}'),
    ("a non-empty object", '{"allow": {"value": false}}'),
    ("not an object", "true"),
    ("not json", "allow"),
]

WEBHOOK_SECRET = "webhook-signing-secret"  # noqa: S105  # pragma: allowlist secret
WEBHOOK_BODY = '{"allow": true}'
WEBHOOK_NOW = 1700000000.0
WEBHOOK_TIMESTAMPS = [
    "1700000000",
    "1700000000.5",
    "1699999700",
    "1699999699",
    "1700000301",
    "nan",
    "NaN",
    "-nan",
    "+nan",
    "inf",
    "-inf",
    "Infinity",
    "1e999",
    "soon",
]


def _timestamp_case(timestamp: str) -> dict[str, Any]:
    body = WEBHOOK_BODY.encode()
    signature = build_webhook_signature(WEBHOOK_SECRET, body, timestamp)
    fresh = verify_webhook_signature(WEBHOOK_SECRET, body, signature, timestamp, now=WEBHOOK_NOW)
    return {"timestamp": timestamp, "signature": signature, "verifies": fresh}


# (name, secret configured, response status, raw body, secret that signed it,
# body it signed or None for the one sent, seconds before now it was signed).
BROWSER_ROLE_CASES: list[tuple[str, bool, int, str, str | None, str | None, float]] = [
    ("signed admin", True, 200, '{"role": "admin"}', WEBHOOK_SECRET, None, 0),
    ("signed operator", True, 200, '{"role": "Operator"}', WEBHOOK_SECRET, None, 0),
    ("signed, an unknown role", True, 200, '{"role": "root"}', WEBHOOK_SECRET, None, 0),
    ("signed, no role", True, 200, "{}", WEBHOOK_SECRET, None, 0),
    ("unsigned admin", True, 200, '{"role": "admin"}', None, None, 0),
    ("signed under another secret", True, 200, '{"role": "admin"}', "not-the-secret", None, 0),
    ("a signature over another body", True, 200, '{"role": "admin"}', WEBHOOK_SECRET, '{"role": "viewer"}', 0),
    ("signed too long ago", True, 200, '{"role": "admin"}', WEBHOOK_SECRET, None, 301),
    ("signed, but not a 200", True, 403, '{"role": "admin"}', WEBHOOK_SECRET, None, 0),
    ("no secret configured, unsigned", False, 200, '{"role": "admin"}', None, None, 0),
]


def _signature_headers(signer: str, body: str, age: float) -> dict[str, str]:
    timestamp = str(WEBHOOK_NOW - age)
    signature = build_webhook_signature(signer, body.encode(), timestamp)
    return {"X-Uterm-Timestamp": timestamp, "X-Uterm-Signature": signature}


async def _browser_role_case(
    name: str, with_secret: bool, status: int, body: str, signer: str | None, signed_body: str | None, age: float
) -> dict[str, Any]:
    headers = {} if signer is None else _signature_headers(signer, signed_body or body, age)
    provider = WebhookAuthorizationProvider("https://policy.invalid/", WEBHOOK_SECRET if with_secret else None)
    principal = Principal(subject_id="alice", roles=frozenset({"viewer"}))
    response = _Response(body, status, headers)
    with (
        mock.patch("provide.uterm.server.authorization.assert_webhook_target_allowed", mock.AsyncMock()),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=WEBHOOK_NOW),
        mock.patch.object(provider._client, "post", mock.AsyncMock(return_value=response)),
    ):
        role = await provider.resolve_browser_role(principal, mock.Mock(session_id="session-a"))
    await provider.aclose()
    return {
        "name": name,
        "secret": WEBHOOK_SECRET if with_secret else None,
        "status": status,
        "body": body,
        "headers": headers,
        "role": role,
    }


GATE_ALLOWS = '{"action": "allow", "rules": [{"pattern": "x"}]}'

# (name, secret configured, response status, secret that signed it, body it
# signed or None for the one sent, seconds before now it was signed).
GATE_ANSWERS: list[tuple[str, bool, int, str | None, str | None, float]] = [
    ("signed", True, 200, WEBHOOK_SECRET, None, 0),
    ("unsigned", True, 200, None, None, 0),
    ("signed under another secret", True, 200, "not-the-secret", None, 0),
    ("a signature over another body", True, 200, WEBHOOK_SECRET, '{"action": "deny"}', 0),
    ("signed too long ago", True, 200, WEBHOOK_SECRET, None, 301),
    ("signed, but not a 200", True, 503, WEBHOOK_SECRET, None, 0),
    ("no secret configured, unsigned", False, 200, None, None, 0),
]


async def _gate_outcome(gate_name: str, secret: str | None, response: _Response) -> str | list[str]:
    context = PolicyContext(worker_id="w1")
    url = "https://policy.invalid/"
    if gate_name == "input":
        gate: Any = WebhookPolicyGate(url, secret)
        ask = gate.intercept_input("ls", context)
    elif gate_name == "fanout":
        gate = WebhookFanOutPolicyGate(url, secret)
        ask = gate.intercept_fanout("ls", context)
    elif gate_name == "output":
        gate = WebhookOutputPolicyGate(url, secret)
        ask = gate.get_redaction_rules(context)
    else:
        gate = WebhookBehavioralAuditGate(url, secret, fail_open=gate_name == "behavioral_fail_open")
        heuristics = ConnectionHeuristics(cps=1.0, jitter=0.0, timestamp=0.0)
        ask = gate.audit_connection(heuristics, context, BehavioralThresholds())
    with (
        mock.patch("provide.uterm.server.bridge.hub.ext._assert_webhook_target_allowed", mock.AsyncMock()),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=WEBHOOK_NOW),
        mock.patch.object(gate._client, "post", mock.AsyncMock(return_value=response)),
    ):
        answer = await ask
    await gate.aclose()
    if gate_name != "output":
        return str(answer.action)
    return "built-in" if answer == default_rules() else [rule.pattern for rule in answer]


async def _gate_answer_case(
    name: str, with_secret: bool, status: int, signer: str | None, signed_body: str | None, age: float
) -> dict[str, Any]:
    headers = {} if signer is None else _signature_headers(signer, signed_body or GATE_ALLOWS, age)
    secret = WEBHOOK_SECRET if with_secret else None
    gates = ("input", "fanout", "behavioral", "behavioral_fail_open", "output")
    return {
        "name": name,
        "secret": secret,
        "status": status,
        "body": GATE_ALLOWS,
        "headers": headers,
        "outcome": {gate: await _gate_outcome(gate, secret, _Response(GATE_ALLOWS, status, headers)) for gate in gates},
    }


class _Response:
    def __init__(self, body: str, status_code: int = 200, headers: dict[str, str] | None = None) -> None:
        self._body = body
        self.status_code = status_code
        self.headers = headers or {}
        self.content = body.encode()

    def json(self) -> Any:
        return json.loads(self._body)


async def _allow_case(name: str, body: str) -> dict[str, Any]:
    provider = WebhookAuthorizationProvider("https://policy.invalid/")
    principal = Principal(subject_id="alice", roles=frozenset({"viewer"}))
    with (
        mock.patch("provide.uterm.server.authorization.assert_webhook_target_allowed", mock.AsyncMock()),
        mock.patch.object(provider._client, "post", mock.AsyncMock(return_value=_Response(body))),
    ):
        allowed = await provider.is_admin(principal)
    await provider.aclose()
    return {"name": name, "body": body, "allowed": allowed}


class _Key:
    """A key as far as the gateway looks: a fingerprint and a public blob."""

    def __init__(self, name: str) -> None:
        self.name = name

    def get_fingerprint(self, _hash_name: str) -> str:
        return f"SHA256:{self.name}"

    def export_public_key(self) -> bytes:
        return f"ssh-ed25519 {self.name}".encode()


class _Resolver:
    async def resolve(self, fingerprint: str, *, pubkey_blob: bytes, username: str) -> ResolvedIdentity | None:
        name = fingerprint.removeprefix("SHA256:")
        if name not in ("alice", "bob"):
            return None
        return ResolvedIdentity(subject=f"user:{name}", claims={}, fingerprint=fingerprint)


async def _ssh_case(name: str, with_resolver: bool, requests: list[str]) -> dict[str, Any]:
    """Drive the server callbacks exactly as asyncssh does for each request."""
    server = _make_no_auth_server_class(_Resolver() if with_resolver else None)()
    for request in requests:
        kind, _, key = request.partition(":")
        if kind == "password":
            succeeded = server.validate_password("user", "anything")
        elif kind == "keyboard-interactive":
            succeeded = server.validate_kbdint_response("user", [])
        else:
            succeeded = await server.validate_public_key("user", _Key(key)) and kind == "signed"
        if succeeded:
            server.auth_completed()
    identity = server._resolved_identity
    accepted = server._accepted_client_key
    return {
        "name": name,
        "resolver": with_resolver,
        "requests": requests,
        "identity": None if identity is None else {"subject": identity.subject, "fingerprint": identity.fingerprint},
        # What selects the per-user token file.
        "accepted_key": None if accepted is None else accepted.name,
    }


# (name, who acquires or null for nobody signed in, who releases, whether they are an admin)
LEASE_CASES: list[tuple[str, str | None, str, bool]] = [
    ("the acquirer", "alice", "alice", False),
    ("a stranger who knows the id", "alice", "mallory", False),
    ("the session's owner", "alice", "carol", False),
    ("an admin", "alice", "root", True),
    ("a lease nobody signed in for", None, "mallory", False),
]


def _lease_request(subject: str | None, *, admin: bool = False) -> Request:
    principal = None if subject is None else Principal(subject_id=subject, roles=frozenset(), scopes=frozenset())
    app = mock.Mock()
    app.state.uterm_registry.get_definition = mock.AsyncMock(return_value=mock.Mock(owner="carol"))
    app.state.uterm_authz.is_admin = mock.AsyncMock(return_value=admin)
    return Request({"type": "http", "app": app, "client": None, "state": {"uterm_principal": principal}})


async def _lease_case(name: str, acquirer: str | None, releaser: str, admin: bool) -> dict[str, Any]:
    hub = TermHub()
    await hub.register_worker("w1", mock.AsyncMock())
    statuses: list[int] = []

    async def release_at_once(worker_id: str) -> None:
        state = hub.registry.get(worker_id)
        if statuses or state is None or state.hijack_session is None:
            return
        statuses.append(0)
        request = _lease_request(releaser, admin=admin)
        answer = await _hijack_release(hub, request, worker_id, state.hijack_session.hijack_id)
        statuses[0] = answer.status_code if isinstance(answer, JSONResponse) else 200

    with mock.patch.object(hub, "broadcast_hijack_state", release_at_once):
        await _hijack_acquire(hub, _lease_request(acquirer), "w1", None)
    return {
        "name": name,
        "acquired_by": acquirer,
        "session_owner": "carol",
        "requester": releaser,
        "admin": admin,
        "status": statuses[0],
    }


# (action, reason) of the policy by the time of the approval.
RELEASES: list[tuple[str, str | None]] = [("allow", None), ("hold", None), ("deny", "frozen"), ("deny", None)]


async def _release_case(action: Any, reason: str | None) -> dict[str, Any]:
    gate = mock.Mock(intercept_fanout=mock.AsyncMock(return_value=PolicyDecision(action="hold")))
    hub = TermHub()
    worker = mock.AsyncMock()
    await hub.register_worker("w1", worker)
    controller = FanOutController(
        hub,
        fanout_policy_gate=gate,
        is_global_admin=mock.AsyncMock(return_value=True),
        resolve_session=mock.AsyncMock(return_value=mock.Mock()),
        can_read_session=mock.AsyncMock(return_value=True),
    )
    hub.fan_out_controller = controller
    alice = Principal(subject_id="alice", roles=frozenset({"admin"}))
    group = FanOutGroup(group_id="g1", name="g", worker_ids=["w1"], created_by="alice", created_at=0.0)
    await controller.create_group(group, principal=alice)
    held = await controller.send("g1", "ls\n", principal=alice, quiesce_ms=1, max_response_ms=200)
    assert held.approval_id is not None
    gate.intercept_fanout.return_value = PolicyDecision(action=action, reason=reason)
    delivered, detail = await hub.resolve_approval(
        "group:g1", held.approval_id, PolicyDecision(action="allow"), held.command
    )
    received = [e for c in worker.send_text.await_args_list for e in ControlFrameDecoder().feed(c.args[0])]
    return {
        "command": "ls\n",
        "now": {"action": action, "reason": reason},
        "delivered": delivered,
        "detail": detail,
        "typed": "".join(event.data for event in received if hasattr(event, "data")),
    }


# (role, admin_session_scope).
ADHOC_CALLERS: list[tuple[str, str | None]] = [
    ("admin", None),
    ("admin", "w1"),
    ("admin", "another-session"),
    ("operator", None),
    ("viewer", None),
]


def _adhoc_cases() -> list[dict[str, Any]]:
    cases = []
    with tempfile.TemporaryDirectory() as home:
        isolated = {
            "HOME": home,
            "XDG_CACHE_HOME": f"{home}/cache",
            "XDG_CONFIG_HOME": f"{home}/config",
            "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token",
        }
        with mock.patch.dict(os.environ, isolated):
            from provide.uterm.server import create_server_app, default_server_config

            for observers in (False, True):
                config = default_server_config()
                config.auth.allow_adhoc_browser_observers = observers
                hub = create_server_app(config, api_only=True).state.uterm_hub
                for role, scope in ADHOC_CALLERS:
                    caller = Principal(subject_id="alice", roles=frozenset({role}), admin_session_scope=scope)
                    browser = mock.Mock()
                    browser.state.uterm_principal = caller
                    try:
                        given = asyncio.run(hub._resolve_browser_role(browser, "w1"))
                    except WebSocketException as exc:
                        assert exc.code == 1008
                        given = None
                    cases.append(
                        {"observers": observers, "role": role, "admin_session_scope": scope, "browser_role": given}
                    )
    return cases


def _graphical_case(call: str, target_id: str) -> dict[str, Any]:
    registry = InMemoryGraphicalTargetRegistry()
    for tenant in ("acme", "globex"):
        registry.add_static(GraphicalTargetDefinition(target_id=f"{tenant}-seed", tenant_id=tenant, protocol="memory"))
    scope, _ = scope_for_tenant("acme")
    assert scope is not None
    error = None
    try:
        if call == "delete":
            registry.delete(scope, target_id)
        else:
            registry.update(scope, GraphicalTargetDefinition(target_id=target_id, tenant_id="acme", protocol="memory"))
    except GraphicalTargetError as exc:
        error = {"code": exc.code.value, "message": exc.message}
    return {"call": call, "tenant": "acme", "target_id": target_id, "error": error}


# Made for this corpus. Nothing else trusts them.
RSA_PRIVATE = (
    "MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDYA2ltlq/+nwsSzUnmYsCnIgb9"  # pragma: allowlist secret
    "49jTAOTsi1h0k9Mlaej4xZSAo6MxwD6EwadxbLwl9VC7yVgwOJ5Es7uHyrhZCrkciOy0DO/WN3+r"  # pragma: allowlist secret
    "R2MBPWn3fx9qemCZ7qyNqWh6ti4es2SHghiBLjC9waaR+v7fiNrSEEvvPqNXbvLVoHPdtR9jLPHu"  # pragma: allowlist secret
    "8A6ugNcQpcXrryyyKXj+w9SB95tpNmKnvJYMLa1YRJs5jCHOrEwguTUIs0aqB8MwDJ0ODkTl02j/"  # pragma: allowlist secret
    "CJ0vmqo+VGRAXc+2PibZS3aZ4ENKDxn3bDc55Tc/rBlxqmiSe7AJohZQzAW0IHZ7OnF7nLTn6TTd"  # pragma: allowlist secret
    "RHUtuJRSdUdXAgMBAAECggEASRwWga2/kTj5AXsTqPMBa0+7+BA2oWurD1g2LvadPwtye0g787Hu"  # pragma: allowlist secret
    "mPcM8detOVlo8JvvoC8MNv3iqzP9o378F77mWf8JxgKe5ezQvAKkQpYrmEWhN2OF8HN0WVnd77Jb"  # pragma: allowlist secret
    "N67VtntUmdwtSPwSyVOfEb76+J/lY2ra08vMSntM29tC5nsrQYRhWXv9IYEtoDr79kY6Pi9l/OYA"  # pragma: allowlist secret
    "51nH9XIGAlnQqrQlSd+IuvRTVtFn7hsL34+mUUo4mf6zq9Rv1qt75cQcXIFdev7HcSJ9OmftWVZG"  # pragma: allowlist secret
    "vqvTkENqeKNvJT2gMYrdi0vJFI5BP2j38wkHSK/tY4G3J52iXSF3IEO1y6t68QKBgQD7K7cTCIQq"  # pragma: allowlist secret
    "wNRrOULp76jPR+a+nHaZvektLjcryPs9JgWFMiXrlrPTtFLa4w82xPulpdIVLEWYIAEGgYP58qWp"  # pragma: allowlist secret
    "QkyVl+somcHSM1Fne3/CfhX7v2e1ln/2G78SGszUMqbj1sE2da4bh11uiOOw4+UJw79uScOtkFCe"  # pragma: allowlist secret
    "ksHy5FCm6QKBgQDcKqYPIqAptZcEMZ0D1Q3UeSiOxpnFKsB+ZViTbfv+1k0N9JkMViSNXgcObucS"  # pragma: allowlist secret
    "wZOeuWdd7fskOkpwq+9d7mXycmCaaGns+AfumdXVaWSeVqHw+FkvT2c7LF5+JMJmga0eVgiDef4X"  # pragma: allowlist secret
    "mRsJwICweUEXZYPkPCajALBXV2D48cIUPwKBgQCvE4+vMrZ93p+yhd2Al0+B/Mp4fzOkgt4wYhCO"  # pragma: allowlist secret
    "8q89tm0OpSANkaSToxRGAxOtx6zpkCZaH9v66AQO9uR5q4uR6ebcN2LxkAusa50Ilus9NQo5yveN"  # pragma: allowlist secret
    "efSEJl8PTaMNHql6E03mmizcf4S+8ahUuuYB4nJjfANrzjaD8iRDHKajUQKBgQCSEH1g9zDY2w9Y"  # pragma: allowlist secret
    "ie3IeBWXy9W7e0jTBPz2Hhh4nvQa6mPuiULsa04Ot73otmz5BZIBMLHCIDuIml9+hqLkZ2AdTAKJ"  # pragma: allowlist secret
    "DhKQUzE3+7lgv24wmfsQGkNY3s329QWvnIWYahnHUX6Oc2W+lCXa/2qhKaCkfAXXaoybgb58A41j"  # pragma: allowlist secret
    "O0juEwKBgFPQy4AIevTtvKzZrVrfeVuMwUNlpfySTW6Ryw1Suefv2VGdlDerPUxhul1agXbdbiyq"  # pragma: allowlist secret
    "RlISECYMKVJNsXsDWkEWWfDahtvjecX7YxY7Jc5R32IF6kn8xmwHng/p53nUL1YvlNYFiifptt4h"  # pragma: allowlist secret
    "lBoxNe+4IxGIdoxNyJYYwpv+Mx5x"  # pragma: allowlist secret
)
EC_PRIVATE = (
    "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgW/CuTcyURalLaH9e0uOOJ8e2r5Is"  # pragma: allowlist secret
    "oOr15Fpk8xdesIuhRANCAAT+dkhZZnKVy0BOxoB7RPOcDGbPEHQmmz4k7SEBFpmQcFGu/XALeu2t"  # pragma: allowlist secret
    "ldxGVRSwJcsgrp9jbkLGU092VSZNC/gz"  # pragma: allowlist secret
)
JWT_NOW = 1_800_000_000
JWT_SECRET = "a shared secret of more than thirty-two characters"  # noqa: S105  # pragma: allowlist secret
JWT_ALGORITHMS = [None, ["RS256"], ["ES256"], ["RS256", "HS256"], ["ES256", "HS256"], ["HS512"]]
JWT_SIGNERS = ["HS256", "HS256 stripped", "HS512", "RS256", "ES256", "none"]


class _JwtClock(dt.datetime):
    @classmethod
    def now(cls, tz: dt.tzinfo | None = None) -> _JwtClock:
        return cls.fromtimestamp(JWT_NOW, tz)


def _private_key(text: str) -> Any:
    return serialization.load_der_private_key(base64.b64decode(text), password=None)


def _jwt_keys() -> dict[str, str]:
    rsa_key, ec_key = _private_key(RSA_PRIVATE), _private_key(EC_PRIVATE)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "corpus")])
    since = dt.datetime(2026, 1, 1, tzinfo=dt.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(rsa_key.public_key())
        .serial_number(1)
        .not_valid_before(since)
        .not_valid_after(since + dt.timedelta(days=36500))
        .sign(rsa_key, hashes.SHA256())
    )
    spki, pem = serialization.PublicFormat.SubjectPublicKeyInfo, serialization.Encoding.PEM
    rsa_pem = rsa_key.public_key().public_bytes(pem, spki).decode()
    ssh = rsa_key.public_key().public_bytes(serialization.Encoding.OpenSSH, serialization.PublicFormat.OpenSSH).decode()
    return {
        "rsa": rsa_pem,
        "rsa after whitespace": f"\n  {rsa_pem}",
        "rsa after a comment": f"the key:\n{rsa_pem}",
        "ec": ec_key.public_key().public_bytes(pem, spki).decode(),
        "certificate": certificate.public_bytes(pem).decode(),
        "ssh-rsa": ssh,
        "ssh-rsa after whitespace": f"\n  {ssh}",
        "shared secret": JWT_SECRET,
    }


def _jwt(signed: str, secret: str, kid: str | None = None) -> str:
    def part(data: bytes) -> str:
        return base64.urlsafe_b64encode(data).rstrip(b"=").decode()

    algorithm = signed.partition(" ")[0]
    auth = AuthConfig()
    claims = {
        "sub": "mallory",
        "roles": ["admin"],
        "exp": JWT_NOW + 600,
        "iss": auth.jwt_issuer,
        "aud": auth.jwt_audience,
    }
    header = {"alg": algorithm, "typ": "JWT"} | ({} if kid is None else {"kid": kid})
    message = f"{part(json.dumps(header).encode())}.{part(json.dumps(claims).encode())}"
    data = message.encode()
    if algorithm == "RS256":
        signature = _private_key(RSA_PRIVATE).sign(data, padding.PKCS1v15(), hashes.SHA256())
    elif algorithm == "ES256":
        # Deterministic, so the corpus is the same every time.
        ecdsa = ec.ECDSA(hashes.SHA256(), deterministic_signing=True)
        r, s = decode_dss_signature(_private_key(EC_PRIVATE).sign(data, ecdsa))
        signature = r.to_bytes(32) + s.to_bytes(32)
    elif algorithm == "none":
        signature = b""
    else:
        key = secret.strip() if signed.endswith("stripped") else secret
        signature = hmac.new(key.encode(), data, algorithm.replace("HS", "sha")).digest()
    return f"{message}.{part(signature)}"


def _jwt_outcome(auth: AuthConfig, token: str) -> str:
    with mock.patch("jwt.api_jwt.datetime", _JwtClock), warnings.catch_warnings():
        warnings.simplefilter("ignore")  # the shared secret is short for HS512
        try:
            principal = LocalIdentityProvider(auth)._principal_from_jwt_token(token)
        except (jwt.PyJWTError, TypeError, ValueError):
            return "refused"
    assert (principal.subject_id, principal.roles) == ("mallory", frozenset({"admin"}))
    return "accepted"


def _jwt_cases() -> dict[str, Any]:
    keys = _jwt_keys()
    cases = []
    for key, text in keys.items():
        for algorithms in JWT_ALGORITHMS:
            auth = AuthConfig(jwt_public_key_pem=text, **({} if algorithms is None else {"jwt_algorithms": algorithms}))
            config = default_server_config()
            config.auth = auth
            try:
                _validate_no_jwt_algorithm_confusion(config)
                startup = "accepted"
            except ValueError:
                startup = "refused"
            for signed in JWT_SIGNERS:
                token = _jwt(signed, text)
                cases.append(
                    {
                        "key": key,
                        "algorithms": algorithms,
                        "startup": startup,
                        "signed": signed,
                        "token": token,
                        "outcome": _jwt_outcome(auth, token),
                    }
                )
    return {"now": JWT_NOW, "keys": keys, "cases": cases}


def _jwks_cases() -> dict[str, Any]:
    pem = _jwt_keys()["rsa"]
    rsa_jwk = jwt.algorithms.RSAAlgorithm.to_jwk(_private_key(RSA_PRIVATE).public_key(), as_dict=True)
    rsa_jwk = {name: rsa_jwk[name] for name in ("kty", "n", "e")}
    octet = base64.urlsafe_b64encode(JWT_SECRET.encode()).rstrip(b"=").decode()
    pem_octet = base64.urlsafe_b64encode(pem.encode()).rstrip(b"=").decode()
    keys = [
        {**rsa_jwk, "kid": "rsa", "use": "sig"},
        {**rsa_jwk, "kid": "rsa with alg", "use": "sig", "alg": "RS256"},
        {"kty": "oct", "kid": "oct", "use": "sig", "k": octet},
        {"kty": "oct", "kid": "oct that holds the RSA key", "use": "sig", "k": pem_octet},
    ]
    signers = [("RS256", "pem"), ("HS256", "pem"), ("HS256", "secret"), ("HS256", "n"), ("none", "pem")]
    secrets = {"pem": pem, "secret": JWT_SECRET, "n": rsa_jwk["n"]}
    cases = []
    for key in keys:
        for algorithms in (["RS256"], ["RS256", "HS256"], ["HS256"]):
            auth = AuthConfig(jwt_jwks_url="https://idp.invalid/jwks", jwt_algorithms=algorithms)
            for signed, secret in signers:
                token = _jwt(signed, secrets[secret], kid=key["kid"])
                _JWKS_CLIENT_CACHE.clear()
                with mock.patch.object(jwt.PyJWKClient, "fetch_data", return_value={"keys": keys}):
                    outcome = _jwt_outcome(auth, token)
                cases.append(
                    {
                        "kid": key["kid"],
                        "algorithms": algorithms,
                        "signed": signed,
                        "with": secret if signed.startswith("HS") else None,
                        "token": token,
                        "outcome": outcome,
                    }
                )
    _JWKS_CLIENT_CACHE.clear()
    return {"now": JWT_NOW, "keys": keys, "pem": pem, "secret": JWT_SECRET, "cases": cases}


def main() -> None:
    corpus = {
        "admin_session_scope": [_scope_case(*case) for case in SCOPE_CASES],
        "governance_answers": {
            "now": WEBHOOK_NOW,
            "cases": [asyncio.run(_gate_answer_case(*case)) for case in GATE_ANSWERS],
        },
        "adhoc_worker": _adhoc_cases(),
        "fanout_release": [asyncio.run(_release_case(*case)) for case in RELEASES],
        "graphical_static_targets": [
            _graphical_case(call, target_id)
            for call in ("update", "delete")
            for target_id in ("acme-seed", "globex-seed", "missing")
        ],
        "jwks_key_confusion": _jwks_cases(),
        "jwt_key_confusion": _jwt_cases(),
        "header_mode": [_header_case(*case) for case in HEADER_CASES],
        "hijack_lease": [asyncio.run(_lease_case(*case)) for case in LEASE_CASES],
        "ssh_gateway": [asyncio.run(_ssh_case(*case)) for case in SSH_SEQUENCES],
        "webhook_allow": [asyncio.run(_allow_case(*case)) for case in ALLOW_BODIES],
        "webhook_browser_role": {
            "now": WEBHOOK_NOW,
            "cases": [asyncio.run(_browser_role_case(*case)) for case in BROWSER_ROLE_CASES],
        },
        "webhook_timestamps": {
            "secret": WEBHOOK_SECRET,
            "body": WEBHOOK_BODY,
            "now": WEBHOOK_NOW,
            "cases": [_timestamp_case(timestamp) for timestamp in WEBHOOK_TIMESTAMPS],
        },
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
