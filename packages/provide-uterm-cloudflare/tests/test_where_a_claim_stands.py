#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A claim that a setting names may stand below another one.

Cloudflare Access puts what an identity provider says below ``custom``.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER
from cf_tokens import JWKS_URL, signed
from provide.uterm.cloudflare.auth.jwt import JwtValidationError, decode_jwt
from provide.uterm.cloudflare.config import CloudflareConfig

from provide.uterm.server.bridge.identity import Principal

NAMESPACED = "https://claims.example.test/roles"


async def _who(claims: dict[str, Any], **settings: str) -> Principal:
    env = {"WORKER_BEARER_TOKEN": WORKER_BEARER, "JWT_JWKS_URL": JWKS_URL, **settings}
    token = signed({"sub": "someone", "exp": 4_102_444_800, **claims})
    return await decode_jwt(token, CloudflareConfig.from_env(env).jwt)


@pytest.mark.parametrize("setting", ["custom.roles", "custom.deeper.roles", f"custom.{NAMESPACED}", NAMESPACED])
async def test_a_role_below_another_claim(setting: str) -> None:
    custom = {"roles": ["admin"], "deeper": {"roles": ["admin"]}, NAMESPACED: ["admin"]}
    who = await _who({"custom": custom, NAMESPACED: ["admin"]}, JWT_ROLES_CLAIM=setting)
    assert who.roles == {"admin"}


async def test_a_scope_below_another_claim() -> None:
    who = await _who({"custom": {"scp": "operator"}}, JWT_SCOPES_CLAIM="custom.scp")
    assert who.roles == {"operator"}


async def test_a_tenant_below_another_claim() -> None:
    claims = {"custom": {"tenant_id": "acme"}, "tenant_id": "globex"}
    assert (await _who(claims, JWT_TENANT_CLAIM="custom.tenant_id")).tenant_id == "acme"
    assert (await _who(claims)).tenant_id == "globex"
    with pytest.raises(JwtValidationError, match=r"invalid custom\.tenant_id claim"):
        await _who({"custom": {"tenant_id": "a/b"}}, JWT_TENANT_CLAIM="custom.tenant_id")


async def test_the_one_session_of_an_admin_below_another_claim() -> None:
    claims = {"roles": ["admin"], "custom": {"only": "s1"}, "admin_session_scope": "s2"}
    below = await _who(claims, JWT_ADMIN_SESSION_SCOPE_CLAIM="custom.only")
    assert (below.admin_session_scope, below.roles) == ("s1", frozenset())
    assert (await _who(claims)).admin_session_scope == "s2"


@pytest.mark.parametrize("said", ["a/b", "", None, 1])
async def test_a_confinement_below_another_claim_that_cannot_be_read(said: object) -> None:
    with pytest.raises(JwtValidationError, match=r"invalid custom\.only claim"):
        await _who({"roles": ["admin"], "custom": {"only": said}}, JWT_ADMIN_SESSION_SCOPE_CLAIM="custom.only")


@pytest.mark.parametrize("custom", [None, "only", {}, {"other": "s1"}])
async def test_an_admin_whom_nothing_confines_there(custom: object) -> None:
    who = await _who({"roles": ["admin"], "custom": custom}, JWT_ADMIN_SESSION_SCOPE_CLAIM="custom.only")
    assert (who.admin_session_scope, who.roles) == (None, {"admin"})


@pytest.mark.parametrize("whole", ["globex", None])
async def test_a_claim_whose_name_has_the_dot_comes_first(whole: str | None) -> None:
    claims = {"custom.tenant_id": whole, "custom": {"tenant_id": "acme"}}
    assert (await _who(claims, JWT_TENANT_CLAIM="custom.tenant_id")).tenant_id == whole


@pytest.mark.parametrize("custom", [None, "tenant_id", ["tenant_id"], {}, {"other": 1}, {"tenant_id": None}])
async def test_where_there_is_none_there_is_none(custom: object) -> None:
    assert (await _who({"custom": custom}, JWT_TENANT_CLAIM="custom.tenant_id")).tenant_id is None


async def test_it_is_not_looked_for_below_unless_the_setting_says_so() -> None:
    who = await _who({"custom": {"roles": ["admin"], "tenant_id": "acme"}})
    assert (who.roles, who.tenant_id) == ({"viewer"}, None)
