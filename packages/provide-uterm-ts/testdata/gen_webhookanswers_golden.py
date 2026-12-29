#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a webhook's answer is worth.

* ``idp_replay``: one server that asks its identity webhook again and again.
  Every step is what the webhook answered (always a 200) at the clock ``at``:
  ``body`` with ``signature`` and ``timestamp`` as its ``X-Uterm-Signature`` and
  ``X-Uterm-Timestamp`` headers, null for one that was not sent. ``subject`` is
  who that makes the caller, null for nobody. An answer lets one caller in: its
  digest is remembered for as long as its timestamp could still be good, and
  the header may be spelt in several ways that hold the same digest.
* ``idp_principal``: who the identity webhook's ``answer``, signed and new, makes
  the caller; ``principal`` is null for nobody. What is there has to be what it
  is described as, since a list of scopes that went missing would be a grant
  nobody meant. What is not there has its default. A role that this server does
  not know is no grant, and is left out.
* ``answer_limit``: whether each webhook's ``body``, followed by blanks up to
  ``padded_to`` bytes, is an answer (``taken``). One that is too long is none,
  and no more of it is read. For ``session_webhook`` and the others whose answer
  says nothing, the status alone counts, so the event is not sent again.
* ``tunnel_endpoint``: what the tunnel client dials for the ``ws_endpoint`` a
  relay answered, when its host resolves to ``resolved``. ``dialled`` is the
  address, or null if none is; ``proxy`` the proxy it is asked for through, which
  is left to resolve a name.
* ``owner_hook``: what the PAM owner hook's ``answer`` says about a login, once
  its signature and nonce were right. ``refused`` leaves the session ownerless,
  as does an ``owner`` of null.
* ``ssh_keys``: the ``fingerprint`` the owner hook is told for one ``line`` of
  ``SSH_AUTH_INFO_0``, null for a line that is left out.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_webhookanswers_golden.py
"""

from __future__ import annotations

import asyncio
import base64
import contextlib
import json
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest import mock

import httpx2
import websockets
from websockets.exceptions import InvalidURI
from websockets.uri import parse_uri

from provide.uterm.server import _http, egress
from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.bridge.hub import ext
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.pam_integration import _create_relay_tunnel
from provide.uterm.server.pam_owner_hook import (
    HookError,
    call_capture_owner_hook,
    fingerprint_ssh_keys,
    validate_hook_answer,
)
from provide.uterm.server.recording import WebhookRecordingStore
from provide.uterm.server.webhook_signing import build_webhook_signature
from provide.uterm.server.webhooks import WebhookConfig, WebhookManager
from provide.uterm.tunnel.client import TunnelClient

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

OUT = Path(__file__).with_name("webhookanswers_golden.json")
SECRET = "webhook-signing-secret-of-the-corpus"  # noqa: S105  # pragma: allowlist secret
URL = "https://policy.example/ask"
NOW = 1_700_000_000.0
ALICE = '{"subject_id":"alice","roles":["operator"]}'
BOB = '{"subject_id":"bob","roles":["viewer"]}'

# How one digest can be written.
SPELLINGS: list[tuple[str, str]] = [
    ("as it was", "sha256={}"),
    ("without the prefix", "{}"),
    ("the prefix in capitals", "SHA256={}"),
    ("the prefix in both", "sHa256={}"),
    ("a blank after the prefix", "sha256= {}"),
    ("a blank before it", " sha256={}"),
    ("a tab after it", "sha256={}\t"),
]

# (clock, body, timestamp or None, how the header is spelt or None).
Step = tuple[float, str, float | None, str | None]
REPLAYS: list[tuple[str, list[Step]]] = [
    *(
        (f"answered again: {name}", [(NOW, ALICE, NOW, "sha256={}"), (NOW + 1, ALICE, NOW, spelt)])
        for name, spelt in SPELLINGS
    ),
    (
        "every answer signed anew",
        [(NOW, ALICE, NOW, "sha256={}"), (NOW + 1, ALICE, NOW + 1, "sha256={}"), (NOW + 1, BOB, NOW + 1, "{}")],
    ),
    (
        "signed by a clock that is ahead",
        [
            (NOW, ALICE, NOW + 300, "sha256={}"),
            (NOW + 301, ALICE, NOW + 300, "sha256={}"),
            (NOW + 600, ALICE, NOW + 300, "sha256={}"),
            (NOW + 601, ALICE, NOW + 300, "sha256={}"),
        ],
    ),
    (
        "refused, and then right",
        [
            (NOW, ALICE, None, "sha256={}"),
            (NOW, ALICE, NOW, None),
            (NOW, ALICE, NOW, "sha512={}"),
            (NOW, ALICE, NOW, "sha256=\u00e9{}"),
            (NOW, ALICE, NOW - 301, "sha256={}"),
            (NOW, ALICE, NOW + 301, "sha256={}"),
            (NOW, ALICE, NOW, "sha256={}"),
        ],
    ),
]


IDP_ANSWERS: list[Any] = [
    {"subject_id": "alice"},
    {
        "subject_id": "alice",
        "roles": ["operator", "viewer"],
        "scopes": ["a", "b"],
        "claims": {"team": {"id": 7}},
        "display_name": "Alice",
        "something_else": 1,
    },
    {"subject_id": " alice "},
    *({"subject_id": subject} for subject in ("", "  ", None, 7, True, ["alice"], {"id": "alice"})),
    {},
    {"roles": ["admin"]},
    *(
        {"subject_id": "alice", "roles": roles}
        for roles in (
            [],
            ["superuser"],
            ["admin", "superuser"],
            [" Admin "],
            [""],
            None,
            "admin",
            7,
            True,
            {"admin": True},
            ["admin", 7],
            ["admin", None],
            [["admin"]],
        )
    ),
    *(
        {"subject_id": "alice", "scopes": scopes}
        for scopes in ([], ["*"], None, "read", 7, {"read": True}, ["read", 7], ["read", None], [["read"]])
    ),
    *({"subject_id": "alice", "claims": claims} for claims in ({}, None, [], [["a", 1]], "a", 7)),
    *(
        {"subject_id": "alice", "tenant_id": tenant}
        for tenant in ("acme", "A.c-m_e", "t" * 128, "t" * 129, "", " ", " acme", "acme/x", ".acme", None, 7, ["acme"])
    ),
    *({"subject_id": "alice", "display_name": name} for name in ("", None, 7, ["Alice"], {"en": "Alice"})),
    [],
    [{"subject_id": "alice"}],
    "alice",
    None,
    7,
]

OWNER_ANSWERS: list[dict[str, Any]] = [
    {"owner": "alice"},
    {"owner": "alice.admin:x_1@host-01"},
    {"owner": "alice", "visibility": "private"},
    {"owner": "alice", "visibility": "operator"},
    {"owner": "alice", "visibility": "public"},
    {"owner": "alice", "visibility": "private\n"},
    {"owner": None},
    {},
    {"owner": ""},
    {"owner": "alice\n"},
    {"owner": "\nalice"},
    {"owner": "alice\nbob"},
    {"owner": "alice "},
    {"owner": "-alice"},
    {"owner": "\u00e9lise"},
    {"owner": "a" * 128},
    {"owner": "a" * 129},
    {"owner": "a" * 128 + "\n"},
    {"owner": "share:abc"},
    {"owner": "shared"},
    {"owner": 5},
]

KEY_BLOB = base64.b64encode(b"\x00\x00\x00\x0bssh-ed25519" + b"\x00\x00\x00\x20" + b"k" * 32).decode()
KEY_LINES = [
    f"publickey ssh-ed25519 {KEY_BLOB}",
    f"publickey ssh-ed25519 {KEY_BLOB}\n",
    f"\npublickey ssh-ed25519 {KEY_BLOB}",
    f"publickey ssh-ed25519 {KEY_BLOB} comment",
    f"publickey ssh-rsa {KEY_BLOB}",
    f"password ssh-ed25519 {KEY_BLOB}",
]


def _owner_case(answer: dict[str, Any]) -> dict[str, Any]:
    try:
        told = validate_hook_answer(json.dumps({**answer, "nonce": "n"}).encode(), "n")
    except HookError:
        return {"answer": answer, "refused": True}
    return {"answer": answer, "refused": False, "owner": told.owner, "visibility": told.visibility}


def _key_case(line: str) -> dict[str, Any]:
    keys = fingerprint_ssh_keys([line])
    return {"line": line, "fingerprint": keys[0].fingerprint if keys else None}


def _answering(response: httpx2.Response) -> Any:
    async def answer(_transport: Any, _request: httpx2.Request) -> httpx2.Response:
        return response

    return answer


async def _replay_case(name: str, steps: list[Step]) -> dict[str, Any]:
    provider = WebhookIdentityProvider(URL, SECRET)
    asker: Any = SimpleNamespace(headers={}, cookies={})
    rows = []
    for at, body, signed_at, spelt in steps:
        timestamp = str(NOW if signed_at is None else signed_at)
        digest = build_webhook_signature(SECRET, body.encode(), timestamp).removeprefix("sha256=")
        signature = None if spelt is None else spelt.format(digest)
        sent = {"X-Uterm-Signature": signature, "X-Uterm-Timestamp": None if signed_at is None else timestamp}
        headers = [(key.encode(), value.encode("latin-1")) for key, value in sent.items() if value is not None]
        response = httpx2.Response(200, headers=headers, content=body.encode())
        with (
            mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", _answering(response)),
            mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=("192.0.2.1",))),
            mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=at),
        ):
            principal = await provider.resolve_principal(asker)
        rows.append(
            {
                "at": at,
                "body": body,
                "signature": signature,
                "timestamp": sent["X-Uterm-Timestamp"],
                "subject": None if principal is None else principal.subject_id,
            }
        )
    return {"name": name, "steps": rows}


async def _principal_case(answer: Any) -> dict[str, Any]:
    body = json.dumps(answer).encode()
    headers = {"X-Uterm-Signature": build_webhook_signature(SECRET, body, str(NOW)), "X-Uterm-Timestamp": str(NOW)}
    response = httpx2.Response(200, headers=headers, content=body)
    asker: Any = SimpleNamespace(headers={}, cookies={})
    with (
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", _answering(response)),
        mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=("192.0.2.1",))),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=NOW),
    ):
        who = await WebhookIdentityProvider(URL, SECRET).resolve_principal(asker)
    if who is None:
        return {"answer": answer, "principal": None}
    lists = {"roles": sorted(who.roles), "scopes": sorted(who.scopes)}
    said = {
        "subject_id": who.subject_id,
        "tenant_id": who.tenant_id,
        "claims": who.claims,
        "display_name": who.display_name,
    }
    return {"answer": answer, "principal": {**said, **lists}}


async def _ask_identity() -> bool:
    asker: Any = SimpleNamespace(headers={}, cookies={})
    provider = WebhookIdentityProvider(URL, SECRET, require_signed_response=False)
    return await provider.resolve_principal(asker) is not None


async def _ask_owner() -> bool:
    config: Any = SimpleNamespace(
        capture_owner_hook_url=URL, capture_owner_hook_secret=SECRET, capture_owner_hook_timeout_s=2.0
    )
    try:
        with mock.patch("provide.uterm.server.pam_owner_hook.secrets.token_urlsafe", return_value="n"):
            await call_capture_owner_hook(
                config, session_id="s1", username="u", tty=None, pid=1, start_ticks=None, ssh_keys=[], clock=lambda: NOW
            )
    except HookError:
        return False
    return True


async def _ask_output_policy() -> bool:
    return await ext.WebhookOutputPolicyGate(URL).get_redaction_rules(CONTEXT) != default_rules()


async def _ask_fanout() -> bool:
    return (await ext.WebhookFanOutPolicyGate(URL).intercept_fanout("ls", CONTEXT)).action == "allow"


async def _ask_audit() -> bool:
    gate = ext.WebhookBehavioralAuditGate(URL)
    heuristics = ext.ConnectionHeuristics(cps=1.0, jitter=0.0, timestamp=0.0)
    return (await gate.audit_connection(heuristics, CONTEXT, ext.BehavioralThresholds())).action == "allow"


async def _ask_input() -> bool:
    return (await ext.WebhookPolicyGate(URL).intercept_input("ls", CONTEXT)).action == "allow"


async def _ask_authorization() -> bool:
    return await WebhookAuthorizationProvider(URL).is_admin(Principal(subject_id="alice", roles=frozenset({"viewer"})))


async def _ask_recording() -> bool:
    return bool((await WebhookRecordingStore(URL).recording_meta("s1"))["exists"])


async def _ask_tunnel() -> bool:
    return await _create_relay_tunnel(URL, "t", "s1", "d") is not None


async def _deliver() -> bool:
    manager = WebhookManager(resolver=lambda _host: ("93.184.216.34",))
    await manager._deliver(WebhookConfig("wh1", "s1", URL, None, None, None), {"type": "snapshot"})
    return True


CONTEXT = ext.PolicyContext(worker_id="w1")
# (webhook, how it is asked, an answer it takes).
ASKERS: list[tuple[str, Callable[[], Awaitable[bool]], str]] = [
    ("identity_provider", _ask_identity, ALICE),
    ("authorization", _ask_authorization, '{"allow":true}'),
    ("input_policy", _ask_input, '{"action":"allow"}'),
    ("fanout_policy", _ask_fanout, '{"action":"allow"}'),
    ("behavioral_audit", _ask_audit, '{"action":"allow"}'),
    ("output_policy", _ask_output_policy, '{"rules":[{"pattern":"x"}]}'),
    ("recording", _ask_recording, '{"exists":true}'),
    ("pam_owner_hook", _ask_owner, '{"nonce":"n","owner":"alice"}'),
    ("pam_relay_tunnel", _ask_tunnel, '{"worker_token":"t","ws_endpoint":"wss://relay.example/t"}'),
    ("session_webhook", _deliver, "ok"),
]


async def _limit_case(webhook: str, ask: Callable[[], Awaitable[bool]], body: str, padded_to: int) -> dict[str, Any]:
    content = body.encode().ljust(padded_to)
    timestamp = str(NOW)
    headers = {
        "X-Uterm-Timestamp": timestamp,
        "X-Uterm-Signature": build_webhook_signature(SECRET, content, timestamp),
    }
    requests = mock.AsyncMock(side_effect=lambda _request: httpx2.Response(200, headers=headers, content=content))
    with (
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", requests),
        mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=("192.0.2.1",))),
        mock.patch("provide.uterm.server.webhook_signing.time.time", return_value=NOW),
    ):
        taken = await ask()
    assert requests.await_count == 1
    return {"webhook": webhook, "body": body, "padded_to": padded_to, "taken": taken}


# An address, so that nothing is looked up.
PROXY = "http://192.0.2.99:3128"
# (ws_endpoint, egress_proxy_url, what the name resolves to).
TUNNEL_ENDPOINTS: list[tuple[str, str | None, tuple[str, ...]]] = [
    ("wss://relay.example/t", None, ("192.0.2.1",)),
    ("wss://relay.example:8443/t", None, ("192.0.2.1", "192.0.2.2")),
    ("ws://relay.example/t", None, ("10.0.0.7",)),
    ("wss://[2001:db8::1]:8443/t", None, ()),
    ("wss://relay.example/t", None, ()),
    ("wss://relay.example/t", None, ("169.254.169.254",)),
    ("wss://relay.example/t", None, ("192.0.2.1", "169.254.169.254")),
    ("wss://169.254.169.254/t", None, ()),
    ("wss://[::ffff:169.254.169.254]/t", None, ()),
    ("wss://relay.example/t", PROXY, ()),
    ("ws://relay.example:8080/t", PROXY, ()),
    ("wss://169.254.169.254/t", PROXY, ()),
    ("wss://metadata.google.internal/t", PROXY, ()),
    ("ws://127.0.0.1:8080/t", PROXY, ()),
    ("https://relay.example/t", None, ("192.0.2.1",)),
    ("wss:///t", None, ()),
]


async def _tunnel_endpoint_case(endpoint: str, proxy: str | None, resolved: tuple[str, ...]) -> dict[str, Any]:
    dials: list[dict[str, Any]] = []

    async def dial(url: str, *, host: str | None = None, proxy: str | None, **_options: Any) -> Any:
        target = parse_uri(url)
        dials.append(
            {
                "dialled": host or target.host,
                "port": target.port,
                "host": target.host,
                "tls": target.secure,
                "proxy": proxy,
            }
        )
        return mock.AsyncMock()

    with (
        mock.patch.object(egress, "_resolve_cached", mock.AsyncMock(return_value=resolved)),
        mock.patch.object(websockets, "connect", dial),
    ):
        # A refusal, or a URL that is not one of a WebSocket.
        with contextlib.suppress(ValueError, InvalidURI):
            await TunnelClient(endpoint, "token", egress_proxy_url=proxy).connect()
    row = {"ws_endpoint": endpoint, "egress_proxy_url": proxy, "resolved": list(resolved)}
    return {**row, **(dials[0] if dials else {"dialled": None})}


def main() -> None:
    corpus = {
        "secret": SECRET,
        "idp_replay": [asyncio.run(_replay_case(*case)) for case in REPLAYS],
        "idp_principal": [asyncio.run(_principal_case(answer)) for answer in IDP_ANSWERS],
        "answer_limit": [
            asyncio.run(_limit_case(*asker, padded_to))
            for asker in ASKERS
            for padded_to in (0, _http.MAX_ANSWER_BYTES, _http.MAX_ANSWER_BYTES + 1)
        ],
        "tunnel_endpoint": [asyncio.run(_tunnel_endpoint_case(*case)) for case in TUNNEL_ENDPOINTS],
        "owner_hook": [_owner_case(answer) for answer in OWNER_ANSWERS],
        "ssh_keys": [_key_case(line) for line in KEY_LINES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
