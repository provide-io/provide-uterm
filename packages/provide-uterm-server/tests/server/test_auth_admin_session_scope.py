#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A JWT may confine its ``admin`` role to a single session."""

from __future__ import annotations

import time
from types import SimpleNamespace

import jwt
import pytest

from provide.uterm.server.auth import LocalIdentityProvider, _admin_session_scope_from_claims
from provide.uterm.server.authorization import LocalAuthorizationProvider
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.models import AuthConfig

JWT_KEY = "uterm-test-secret-32-byte-minimum-key"  # pragma: allowlist secret


def _session(session_id: str, owner: str | None = None):
    class _Definition:
        pass

    definition = _Definition()
    definition.session_id = session_id
    definition.owner = owner
    definition.visibility = "private"
    return definition


def test_absent_claim_leaves_existing_tokens_global() -> None:
    assert _admin_session_scope_from_claims({"sub": "someone"}) is None


_MALFORMED = ["", "   ", "has space", "../escape", "a" * 129, "semi;colon", None, 42, True, ["session-a"], {}]


@pytest.mark.parametrize("value", _MALFORMED)
def test_malformed_scopes_are_refused(value: object) -> None:
    with pytest.raises(ValueError, match="invalid admin_session_scope claim"):
        _admin_session_scope_from_claims({"admin_session_scope": value})


@pytest.mark.parametrize("value", _MALFORMED)
def test_a_token_with_a_malformed_scope_authenticates_nobody(value: object) -> None:
    """The issuer meant to confine this admin; failing to read how is not "globally"."""
    auth = AuthConfig(mode="jwt", jwt_public_key_pem=JWT_KEY, jwt_algorithms=["HS256"])
    now = int(time.time())
    token = jwt.encode(
        {
            "sub": "scoped",
            "roles": ["admin"],
            "admin_session_scope": value,
            "iss": auth.jwt_issuer,
            "aud": auth.jwt_audience,
            "exp": now + 600,
        },
        key=JWT_KEY,
        algorithm="HS256",
    )
    principal = LocalIdentityProvider(auth).resolve_principal_sync(
        SimpleNamespace(headers={"authorization": f"Bearer {token}"}, cookies={})
    )
    assert principal.subject_id == "anonymous"
    assert principal.roles == frozenset({"viewer"})


def test_a_well_formed_scope_is_accepted() -> None:
    assert _admin_session_scope_from_claims({"admin_session_scope": "pam-suokki-capture-42"}) == (
        "pam-suokki-capture-42"
    )


@pytest.mark.asyncio
async def test_a_scoped_admin_is_not_a_global_admin() -> None:
    provider = LocalAuthorizationProvider()
    scoped = Principal(
        subject_id="blackbetty:7",
        roles=frozenset({"admin"}),
        scopes=frozenset({"*"}),
        admin_session_scope="session-a",
    )

    assert await provider.is_admin(scoped) is False
    assert provider._is_admin_for_session(scoped, _session("session-a")) is True
    assert provider._is_admin_for_session(scoped, _session("session-b")) is False


@pytest.mark.asyncio
async def test_an_unscoped_admin_keeps_global_reach() -> None:
    provider = LocalAuthorizationProvider()
    globally = Principal(subject_id="ops", roles=frozenset({"admin"}), scopes=frozenset({"*"}))

    assert await provider.is_admin(globally) is True
    assert provider._is_admin_for_session(globally, _session("anything")) is True
