#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The SSH gateway asserts an identity only for a key that signed the session.

Public-key auth is two requests (RFC 4252 section 7): an unsigned "would you
accept this key?" probe, then the signed one. The probe needs only the ``.pub``
file, so an identity taken from it is an identity anybody can claim.
"""

from __future__ import annotations

from typing import Any

import asyncssh
import pytest

from provide.uterm.auth import ResolvedIdentity
from provide.uterm.gateway._ssh_handler import _make_no_auth_server_class


class _VictimResolver:
    """Knows exactly one key: the victim's."""

    def __init__(self, fingerprint: str) -> None:
        self._fingerprint = fingerprint

    async def resolve(self, fingerprint: str, *, pubkey_blob: bytes, username: str) -> ResolvedIdentity | None:
        if fingerprint != self._fingerprint:
            return None
        return ResolvedIdentity(subject="user:victim", claims={}, fingerprint=fingerprint)


class _PublicHalfOnly(asyncssh.SSHKeyPair):
    """The victim's public key, with no way to sign for it.

    ``sign`` answers with another key's signature: the server has to see the
    probe succeed and the signed request fail, which is as far as somebody
    holding only the ``.pub`` can get.
    """

    def __init__(self, victim: asyncssh.SSHKey, attacker: asyncssh.SSHKey) -> None:
        public = victim.convert_to_public()
        super().__init__(
            public.algorithm,
            public.algorithm,
            public.sig_algorithms,
            public.sig_algorithms,
            public.public_data,
            None,
        )
        self._attacker = attacker

    def sign(self, data: bytes) -> bytes:
        return self._attacker.sign(data, self.sig_algorithm)


class _KbdintClient(asyncssh.SSHClient):
    def kbdint_auth_requested(self) -> str:
        return ""

    def kbdint_challenge_received(self, name: str, instructions: str, lang: str, prompts: Any) -> list[str]:
        return []


async def _connect(client_keys: list[Any], resolver: _VictimResolver | None, **options: Any) -> Any:
    """Log in to a gateway server class and return its server instance."""
    base = _make_no_auth_server_class(resolver)
    servers: list[Any] = []

    def factory() -> Any:
        servers.append(base())
        return servers[-1]

    listener = await asyncssh.create_server(
        factory, "127.0.0.1", 0, server_host_keys=[asyncssh.generate_private_key("ssh-ed25519")]
    )
    try:
        conn, _client = await asyncssh.create_connection(
            _KbdintClient,
            "127.0.0.1",
            listener.get_port(),
            known_hosts=None,
            username="victim",
            client_keys=client_keys,
            agent_path=None,
            config=None,
            **options,
        )
        conn.close()
        await conn.wait_closed()
    finally:
        listener.close()
        await listener.wait_closed()
    return servers[-1]


@pytest.mark.parametrize("fallback", ["password", "keyboard-interactive"])
async def test_public_half_alone_does_not_carry_the_identity(fallback: str) -> None:
    victim = asyncssh.generate_private_key("ssh-ed25519")
    attacker = asyncssh.generate_private_key("ssh-ed25519")

    server = await _connect(
        [_PublicHalfOnly(victim, attacker)],
        _VictimResolver(victim.get_fingerprint("sha256")),
        password="anything",  # pragma: allowlist secret
        preferred_auth=f"publickey,{fallback}",
    )

    assert server._resolved_identity is None
    # The accepted key selects the per-user token file, so it is an identity too.
    assert server._accepted_client_key is None


async def test_signing_with_the_key_carries_the_identity() -> None:
    victim = asyncssh.generate_private_key("ssh-ed25519")
    fingerprint = victim.get_fingerprint("sha256")

    server = await _connect([victim], _VictimResolver(fingerprint))

    assert server._resolved_identity == ResolvedIdentity(subject="user:victim", claims={}, fingerprint=fingerprint)
    assert server._accepted_client_key.get_fingerprint("sha256") == fingerprint


async def test_the_signing_key_replaces_an_earlier_offer() -> None:
    victim = asyncssh.generate_private_key("ssh-ed25519")
    attacker = asyncssh.generate_private_key("ssh-ed25519")

    server = await _connect(
        [_PublicHalfOnly(victim, attacker), attacker],
        _VictimResolver(victim.get_fingerprint("sha256")),
        preferred_auth="publickey",
    )

    assert server._resolved_identity is None
    assert server._accepted_client_key.get_fingerprint("sha256") == attacker.get_fingerprint("sha256")


async def test_an_offered_key_is_not_an_accepted_key_without_a_resolver() -> None:
    victim = asyncssh.generate_private_key("ssh-ed25519")
    attacker = asyncssh.generate_private_key("ssh-ed25519")

    server = await _connect(
        [_PublicHalfOnly(victim, attacker)],
        None,
        password="anything",  # pragma: allowlist secret
        preferred_auth="publickey,password",
    )

    assert server._accepted_client_key is None
