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
  or not it does. ``bare`` keys are the base64 of the DER alone, without the
  header lines of a PEM: still a public key, where a random secret in base64
  is still a secret.
* ``jwks_key_confusion``: the same with the key set ``keys`` at a JWKS URL.
  ``pem`` is the text of its RSA key and ``secret`` the bytes of its ``oct`` one.
* ``jwt_key_kinds``: the same for the other kinds of public key: Edwards curves,
  whose one algorithm is ``EdDSA``, and the elliptic curves, of which each has an
  algorithm of its own. ``cases`` are for a configured PEM (a name in ``pems``),
  ``jwks_cases`` for a key set (``keys``) whose key ``kid`` the token names. A key
  that is spoilt, or is for something else, verifies nothing, and nor does an
  Ed448 key in a set unless it names its ``alg``.
* ``jwks_fetch``: what one fetch of the key set at ``url`` makes of an answer with
  ``status``, ``headers`` and ``body``, followed by spaces up to ``padded_to``
  bytes. ``requests`` is everything that was sent, all of it to ``resolved``;
  ``key`` is what a token that names ``k1`` is verified with, null for nothing.
  ``limits`` holds the longest answer and the longest wait for one, in all; how
  long a set is believed; and how long after a fetch an unknown key id, and
  after a failure anything, causes no other.
* ``jwks_cache``: one key set over time, by those limits. Each step is a token
  that names ``kid`` and comes ``at`` seconds after the first, while the issuer
  publishes the keys ``published`` (null: it answers 503). ``fetched`` is whether
  this token caused a fetch, ``found`` whether its key was there. A known key is
  good without a fetch until the set is too old; then only a fetch that succeeds
  makes any key good.
* ``adhoc_worker``: the role a browser gets on worker ``w1``, which has no
  registered session; null is a refusal (close code 1008). An admin whose
  ``admin_session_scope`` is set is not a global one, whatever it names.
  ``observers`` is ``auth.allow_adhoc_browser_observers``.
* ``auth_startup``: whether a server with these ``auth`` settings, all others at
  their defaults, starts on this bind ``host``; ``error`` is null when it does.
  Loopback is three names, whatever their case and the space around them, and
  everything else is routable, unreadable hosts included. A secret that is blank
  is missing. No error holds a secret.
* ``auth_modes``: the HTTP ``status`` a whole server in this ``mode`` answers
  ``GET /api/sessions`` with, for the ``headers`` sent. ``{key}`` is a good API key.
* ``share_paths``: the ``session`` whose share cookie is good for ``path``, on a
  server whose pages are under ``ui.app_path``, here as it was written; null: no
  cookie is, and the caller has to say who it is as anywhere else.
* ``worker_admission``: whether a peer that sends ``presented`` as its bearer token
  (null: no header) may register as worker ``w1`` on the worker socket
  (``worker``) and as its tunnel agent (``tunnel``), where the tunnel may have a
  token of its own. A hub without a token, or with a blank one, admits nobody
  unless the program that made it set ``allow_workers_without_token``.
* ``worker_token_refusals``: the HTTP ``status`` a whole server (``jwt`` mode)
  answers an upgrade to ``path`` with, for a wrong worker token. ``presented`` is
  sent as Latin-1: a token that is not ASCII is as wrong as any other.
* ``fanout_hold``: the events of each session of a group after ``principal`` sent
  ``command`` and the policy held it. The group itself has none. A session in
  ``unreadable`` is one the sender may not read, which the command would not
  reach either. ``data`` has the answer's approval id also, as ``request_id``.
  A command is written there without its secrets, and cut after that.
* ``fanout_outcomes``: the same group, with an admin and a viewer connected to each
  session, after the held command was decided: ``decision`` is ``approve`` (with
  ``now`` from the policy, as below), ``reject`` or ``expire``. ``approvals`` has
  what each of them was sent about it, and the ``approval_resolved`` events. The
  ``request_id`` is ``<id>``, and ``expires_at`` left out.
* ``approvals_shown``: who is shown a held command. ``later`` has which of the
  approvals in ``held`` a browser that connects to ``w1`` is sent at once as
  ``approval_pending``, and ``typed`` what each browser in a session is sent when
  the input policy holds ``command`` there, and what its terminal is sent when
  that is rejected. ``who`` is ``admin`` of the server, admin of that session
  alone by a share (``session_admin``), ``operator`` or ``viewer``. Only the first
  may decide, and reads it whole.
* ``typed_events``: the ``keys`` of the ``input_send`` and ``hijack_send`` events after
  a browser and a REST lease typed ``keys``: without their secrets, and cut to 120
  characters after that.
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
import contextlib
import json
import os
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING, Any, cast
from unittest import mock

import httpx2
from _security_identity_approvals import event_cases, outcome_cases, shown_cases
from _security_identity_auth import jwks_cache_cases, jwks_cases, jwks_fetch_cases, jwt_cases, startup_cases
from _security_identity_keys import key_kind_cases
from fastapi import FastAPI, Request, WebSocketException
from fastapi.responses import JSONResponse
from fastapi.testclient import TestClient
from provide.uterm.gateway._ssh_handler import _make_no_auth_server_class
from starlette.testclient import WebSocketDenialResponse

from provide.uterm.auth import ResolvedIdentity
from provide.uterm.control_channel import ControlFrameDecoder
from provide.uterm.server import egress
from provide.uterm.server.app.factory_tunnel_auth import share_session_id_for, share_session_patterns
from provide.uterm.server.auth import LocalIdentityProvider, _admin_session_scope_from_claims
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
from provide.uterm.server.config_schema import UiConfig, mount_prefix
from provide.uterm.server.graphical_targets import (
    GraphicalTargetDefinition,
    GraphicalTargetError,
    InMemoryGraphicalTargetRegistry,
    scope_for_tenant,
)
from provide.uterm.server.models import AuthConfig
from provide.uterm.server.webhook_signing import build_webhook_signature, verify_webhook_signature
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.token_hash import hash_token

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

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


@contextlib.contextmanager
def _answered(body: str, status: int = 200, headers: dict[str, str] | None = None) -> Iterator[None]:
    """Every webhook asked in here answers this."""
    response = httpx2.Response(status, headers=headers, content=body.encode())
    with (
        mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=("192.0.2.1",))),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=WEBHOOK_NOW),
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", mock.AsyncMock(return_value=response)),
    ):
        yield


async def _browser_role_case(
    name: str, with_secret: bool, status: int, body: str, signer: str | None, signed_body: str | None, age: float
) -> dict[str, Any]:
    headers = {} if signer is None else _signature_headers(signer, signed_body or body, age)
    provider = WebhookAuthorizationProvider("https://policy.invalid/", WEBHOOK_SECRET if with_secret else None)
    principal = Principal(subject_id="alice", roles=frozenset({"viewer"}))
    with _answered(body, status, headers):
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


async def _gate_outcome(gate_name: str, secret: str | None, status: int, headers: dict[str, str]) -> str | list[str]:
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
    with _answered(GATE_ALLOWS, status, headers):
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
        "outcome": {gate: await _gate_outcome(gate, secret, status, headers) for gate in gates},
    }


async def _allow_case(name: str, body: str) -> dict[str, Any]:
    provider = WebhookAuthorizationProvider("https://policy.invalid/")
    principal = Principal(subject_id="alice", roles=frozenset({"viewer"}))
    with _answered(body):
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


# (hub's worker token, workers without a token are allowed, tunnel's own token, presented).
ADMISSIONS: list[tuple[str | None, bool, str | None, str | None]] = [
    (None, False, None, None),
    (None, False, None, "anything"),
    (None, True, None, None),
    (None, True, None, "anything"),
    ("", False, None, None),
    ("", False, None, ""),
    ("  ", False, None, "  "),
    ("  ", True, None, None),
    ("hub-token", False, None, None),
    ("hub-token", False, None, "hub-token"),
    ("hub-token", False, None, "another"),
    ("hub-token", False, None, "\u00e9"),
    ("hub-token", True, None, None),
    ("hub-token", True, None, "another"),
    ("hub-token", True, None, "hub-token"),
    (None, False, "tunnel-token", "tunnel-token"),
    (None, False, "tunnel-token", None),
    (None, True, "tunnel-token", None),
    (None, True, "tunnel-token", "another"),
    ("hub-token", False, "tunnel-token", "tunnel-token"),
    ("hub-token", False, "tunnel-token", "hub-token"),
    ("hub-token", False, "tunnel-token", "another"),
]


def _registers(path: str, token: str | None, allowed: bool, own: str | None, presented: str | None) -> bool:
    hub = TermHub(worker_token=token, allow_workers_without_token=allowed)
    registered = mock.AsyncMock(side_effect=hub.register_worker)
    app = FastAPI()
    app.state.uterm_tunnel_tokens = {} if own is None else {"w1": {"worker_token_hash": hash_token(own)}}
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    headers = {} if presented is None else {"Authorization": f"Bearer {presented}".encode("latin-1")}
    with (
        mock.patch.object(hub, "register_worker", registered),
        TestClient(app) as client,
        client.websocket_connect(path, headers=cast("dict[str, str]", headers)),
    ):
        pass
    return bool(registered.await_count)


def _admission_cases() -> list[dict[str, Any]]:
    return [
        {
            "hub_token": token,
            "allow_workers_without_token": allowed,
            "tunnel_token": own,
            "presented": presented,
            "worker": _registers("/ws/worker/w1/term", token, allowed, own, presented),
            "tunnel": _registers("/tunnel/w1", token, allowed, own, presented),
        }
        for token, allowed, own, presented in ADMISSIONS
    ]


def _worker_token_refusals() -> list[dict[str, Any]]:
    from provide.uterm.server import create_server_app, default_server_config

    config = default_server_config()
    config.auth.mode = "jwt"
    config.auth.jwt_algorithms = ["HS256"]
    config.auth.jwt_public_key_pem = config.auth.worker_bearer_token = "k" * 40
    client = TestClient(create_server_app(config, api_only=True))
    cases = []
    for path in ("/ws/worker/w1/term", "/tunnel/w1"):
        for presented in ("another", "r\u00e9sum\u00e9", "\u00ff"):
            headers = {"Authorization": f"Bearer {presented}".encode("latin-1")}
            try:
                with client.websocket_connect(path, headers=cast("dict[str, str]", headers)):
                    raise AssertionError("admitted")
            except WebSocketDenialResponse as refused:
                cases.append({"path": path, "presented": presented, "status": refused.status_code})
    return cases


def _auth_mode_cases() -> list[dict[str, Any]]:
    from provide.uterm.server import create_server_app, default_server_config

    rows = []
    for mode in ("api_key", "webhook"):
        config = default_server_config()
        config.auth.mode = cast("Any", mode)
        config.auth.api_keys_enabled = True
        config.auth.worker_bearer_token = "k" * 40
        app = create_server_app(config, api_only=True)
        client = TestClient(app, raise_server_exceptions=False)
        key = app.state.uterm_api_key_store.create_for_tenant("t1", "corpus", scopes=frozenset({"admin"}))[0]
        for headers in (
            {},
            {"Authorization": "Bearer nobody.knows.it"},
            {"X-Uterm-Principal": "ada", "X-Uterm-Role": "admin"},
            {"X-Api-Key": "nobody-knows-it"},
            {"X-Api-Key": "{key}"},
        ):
            sent = {name: value.replace("{key}", key) for name, value in headers.items()}
            status = client.get("/api/sessions", headers=sent).status_code
            rows.append({"mode": mode, "headers": headers, "status": status})
    return rows


def _share_path_cases() -> list[dict[str, Any]]:
    rows = []
    for app_path in ("/app", "/console", "tools/a.b/", "/"):
        ui = UiConfig(app_path=app_path)
        patterns = share_session_patterns(ui)
        at = mount_prefix(ui.app_path)
        pages = [f"{at}/{page}/s1" for page in ("session", "operator", "replay", "inspect", "connect")]
        others = [
            "/app/session/s1",
            "/tools/a-b/session/s1",
            f"/x{at}/session/s1",
            f"{at}/session/s1/x",
            f"{at}/session",
        ]
        rest = ["/api/sessions/s1", "/api/sessions/s1/events", "/ws/browser/s1/term", "/worker/s1/hijack/acquire"]
        rows += [
            {"app_path": app_path, "path": path, "session": share_session_id_for(path, patterns)}
            for path in dict.fromkeys(pages + others + rest)
        ]
    return rows


# The cut at 500 characters goes through the secret of the second.
HELD_COMMANDS = ["echo " + "x" * 600 + "\n", "echo " + "x" * 475 + " password=" + "hunter2" * 6 + " --now\n", "id\n"]


async def _hold_case(command: str) -> dict[str, Any]:
    gate = mock.Mock(intercept_fanout=mock.AsyncMock(return_value=PolicyDecision(action="hold")))
    hub = TermHub()
    members = ["w1", "w2", "secret"]
    for worker_id in members:
        await hub.register_worker(worker_id, mock.AsyncMock())
    controller = FanOutController(
        hub,
        fanout_policy_gate=gate,
        is_global_admin=mock.AsyncMock(return_value=True),
        resolve_session=mock.AsyncMock(side_effect=lambda worker_id: worker_id),
        can_read_session=mock.AsyncMock(side_effect=lambda _principal, session: session != "secret"),
    )
    alice = Principal(subject_id="alice", roles=frozenset({"admin"}))
    group = FanOutGroup(group_id="g1", name="g", worker_ids=members, created_by="alice", created_at=0.0)
    await controller.create_group(group, principal=alice)
    held = await controller.send("g1", command, principal=alice)
    events: dict[str, list[dict[str, Any]]] = {}
    for worker_id in members:
        events[worker_id] = []
        for event in await hub.get_recent_events(worker_id, 10):
            if event["type"] == "terminal.fanout.hold":
                assert event["data"].pop("request_id") == held.approval_id
                events[worker_id].append({"type": event["type"], "data": event["data"]})
    return {"principal": "alice", "group_id": "g1", "unreadable": ["secret"], "command": command, "events": events}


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
    from provide.uterm.server import create_server_app, default_server_config

    cases = []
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
            cases.append({"observers": observers, "role": role, "admin_session_scope": scope, "browser_role": given})
    return cases


def _isolated(record: Callable[[], list[dict[str, Any]]]) -> list[dict[str, Any]]:
    """What *record* returns when the server it starts cannot find the operator's own files."""
    with tempfile.TemporaryDirectory() as home:
        isolated = {
            "HOME": home,
            "XDG_CACHE_HOME": f"{home}/cache",
            "XDG_CONFIG_HOME": f"{home}/config",
            "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token",
        }
        with mock.patch.dict(os.environ, isolated):
            return record()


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


def main() -> None:
    corpus = {
        "admin_session_scope": [_scope_case(*case) for case in SCOPE_CASES],
        "governance_answers": {
            "now": WEBHOOK_NOW,
            "cases": [asyncio.run(_gate_answer_case(*case)) for case in GATE_ANSWERS],
        },
        "adhoc_worker": _isolated(_adhoc_cases),
        "auth_startup": startup_cases(),
        "worker_admission": _admission_cases(),
        "auth_modes": _isolated(_auth_mode_cases),
        "share_paths": _share_path_cases(),
        "worker_token_refusals": _isolated(_worker_token_refusals),
        "fanout_hold": [asyncio.run(_hold_case(command)) for command in HELD_COMMANDS],
        "fanout_outcomes": outcome_cases(),
        "approvals_shown": shown_cases(),
        "typed_events": event_cases(),
        "fanout_release": [asyncio.run(_release_case(*case)) for case in RELEASES],
        "graphical_static_targets": [
            _graphical_case(call, target_id)
            for call in ("update", "delete")
            for target_id in ("acme-seed", "globex-seed", "missing")
        ],
        "jwks_fetch": jwks_fetch_cases(),
        "jwks_cache": jwks_cache_cases(),
        "jwks_key_confusion": jwks_cases(),
        "jwt_key_confusion": jwt_cases(),
        "jwt_key_kinds": key_kind_cases(),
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
