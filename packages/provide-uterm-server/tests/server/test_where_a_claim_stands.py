#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A claim that a setting names may stand below another one.

Cloudflare Access puts what an identity provider says below ``custom``.
"""

from __future__ import annotations

import time
from pathlib import Path
from typing import Any

import jwt
import pytest

from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.dev_idp import setup_dev_idp
from provide.uterm.server.models import AuthConfig

SECRET = "not-a-secret-only-for-these-tests"  # pragma: allowlist secret
NAMESPACED = "https://claims.example.test/roles"


def _who(claims: dict[str, Any], **settings: str) -> Principal:
    auth = AuthConfig(mode="jwt", jwt_public_key_pem=SECRET, **settings)
    said = {"sub": "someone", "iss": auth.jwt_issuer, "aud": auth.jwt_audience, "exp": time.time() + 600}
    return LocalIdentityProvider(auth)._principal_from_jwt_token(jwt.encode(said | claims, SECRET, "HS256"))


@pytest.mark.parametrize("setting", ["custom.roles", "custom.deeper.roles", f"custom.{NAMESPACED}", NAMESPACED])
def test_a_role_below_another_claim(setting: str) -> None:
    custom = {"roles": ["admin"], "deeper": {"roles": ["admin"]}, NAMESPACED: ["admin"]}
    assert _who({"custom": custom, NAMESPACED: ["admin"]}, jwt_roles_claim=setting).roles == {"admin"}


def test_a_scope_below_another_claim() -> None:
    assert _who({"custom": {"scp": "a b"}}, jwt_scopes_claim="custom.scp").scopes == {"a", "b"}


def test_a_tenant_below_another_claim() -> None:
    claims = {"custom": {"tenant_id": "acme"}, "tenant_id": "globex"}
    assert _who(claims, jwt_tenant_claim="custom.tenant_id").tenant_id == "acme"
    assert _who(claims).tenant_id == "globex"
    with pytest.raises(ValueError, match=r"^invalid tenant_id claim$"):
        _who({"custom": {"tenant_id": "a/b"}}, jwt_tenant_claim="custom.tenant_id")


@pytest.mark.parametrize("whole", ["globex", None])
def test_a_claim_whose_name_has_the_dot_comes_first(whole: str | None) -> None:
    claims = {"custom.tenant_id": whole, "custom": {"tenant_id": "acme"}}
    assert _who(claims, jwt_tenant_claim="custom.tenant_id").tenant_id == whole


@pytest.mark.parametrize("custom", [None, "tenant_id", ["tenant_id"], {}, {"other": 1}, {"tenant_id": None}])
def test_where_there_is_none_there_is_none(custom: object) -> None:
    assert _who({"custom": custom}, jwt_tenant_claim="custom.tenant_id").tenant_id is None


def test_it_is_not_looked_for_below_unless_the_setting_says_so() -> None:
    who = _who({"custom": {"roles": ["admin"], "scope": "x", "tenant_id": "acme"}})
    assert (who.roles, who.scopes, who.tenant_id) == ({"viewer"}, frozenset(), None)


def test_the_token_of_a_development_server_has_its_claims_where_it_looks_for_them(tmp_path: Path) -> None:
    auth = AuthConfig(mode="dev_token", jwt_roles_claim="custom.roles", jwt_tenant_claim="custom.tenant_id")
    token = setup_dev_idp(auth, token_path=tmp_path / "dev_token", roles=("operator",), tenant="acme")
    who = LocalIdentityProvider(auth)._principal_from_jwt_token(token)
    assert (who.roles, who.tenant_id) == ({"operator"}, "acme")
