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
import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

import httpx2

from provide.uterm.server import egress
from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.pam_owner_hook import HookError, fingerprint_ssh_keys, validate_hook_answer
from provide.uterm.server.webhook_signing import build_webhook_signature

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


def main() -> None:
    corpus = {
        "secret": SECRET,
        "idp_replay": [asyncio.run(_replay_case(*case)) for case in REPLAYS],
        "owner_hook": [_owner_case(answer) for answer in OWNER_ANSWERS],
        "ssh_keys": [_key_case(line) for line in KEY_LINES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
