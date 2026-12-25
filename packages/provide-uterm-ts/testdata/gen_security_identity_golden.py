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

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_security_identity_golden.py
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from typing import Any

from provide.uterm.gateway._ssh_handler import _make_no_auth_server_class

from provide.uterm.auth import ResolvedIdentity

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


def main() -> None:
    corpus = {
        "ssh_gateway": [asyncio.run(_ssh_case(*case)) for case in SSH_SEQUENCES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
