#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whose address is in ``JWT_ADMIN_EMAILS`` is an admin, whatever roles the token has.

A token of Cloudflare Access says who somebody is, and seldom what they may do.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Fleet, bearer
from cf_tokens import signed
from provide.uterm.cloudflare.config import CloudflareConfig

SETTINGS = {"JWT_ADMIN_EMAILS": " Alice@Example.test , bob@example.test,", "JWT_DEFAULT_ROLE": "operator"}
ALICE = {"sub": "a-person", "email": "alice@example.test"}


async def _status(claims: dict[str, Any], path: str = "/api/sessions", settings: dict[str, str] | None = None) -> int:
    """What it answers to whoever wants to delete, which takes an admin."""
    fleet = Fleet(**(SETTINGS if settings is None else settings))
    fleet.registry.say("s1", owner="somebody", visibility="private")
    headers = bearer(signed({"exp": 4_102_444_800, **claims}))
    return (await fleet.ask(path, headers, "DELETE", {"filter": {}})).status


@pytest.mark.parametrize(
    "email", ["alice@example.test", "ALICE@example.TEST", " alice@example.test ", "bob@example.test"]
)
async def test_an_address_of_the_list_makes_an_admin(email: str) -> None:
    assert await _status({**ALICE, "email": email}) == 200


@pytest.mark.parametrize(
    "email",
    [
        "carol@example.test",
        "alice@example.test.evil.test",
        "malice@example.test",
        "@example.test",
        "example.test",
        "",
        None,
        ["alice@example.test"],
        # In lower case this is an ordinary k, but it is another address.
        "\u212aim@example.test",
    ],
)
async def test_any_other_does_not(email: object) -> None:
    settings = {**SETTINGS, "JWT_ADMIN_EMAILS": "alice@example.test,kim@example.test"}
    assert await _status({**ALICE, "email": email}, settings=settings) == 403


@pytest.mark.parametrize("settings", [{}, {"JWT_ADMIN_EMAILS": ""}, {"JWT_ADMIN_EMAILS": " , "}])
async def test_without_the_list_nobody_is_one(settings: dict[str, str]) -> None:
    assert await _status(ALICE, settings=settings) == 403
    assert await _status({**ALICE, "email": ""}, settings=settings) == 403


@pytest.mark.parametrize(
    ("verified", "status"),
    [(True, 200), ("true", 200), (None, 200), (False, 403), ("false", 403), (0, 403), ("", 403), ("yes", 403)],
)
async def test_an_address_that_nobody_verified_counts_for_nothing(verified: object, status: int) -> None:
    assert await _status({**ALICE, "email_verified": verified}) == status
    assert await _status({**ALICE, "custom": {"email_verified": verified}}) == status


async def test_a_service_token_is_none_by_an_address() -> None:
    assert await _status({**ALICE, "common_name": "a-service"}) == 403


async def test_an_admin_of_one_session_stays_that() -> None:
    confined = {**ALICE, "admin_session_scope": "s1"}
    assert await _status(confined) == 403
    assert await _status(confined, "/api/sessions/s2") == 404


@pytest.mark.parametrize(("tenant", "left"), [(None, []), ("acme", ["session:s1"])])
async def test_an_admin_of_a_tenant_stays_that(tenant: str | None, left: list[str]) -> None:
    fleet = Fleet(**SETTINGS)
    fleet.registry.say("s1", owner="somebody", visibility="private")
    fleet.registry.say("s2", owner="somebody", visibility="private", tenant_id="acme")
    headers = bearer(signed({**ALICE, "exp": 4_102_444_800, "tenant_id": tenant}))
    assert (await fleet.ask("/api/sessions", headers, "DELETE", {"filter": {}})).status == 200
    assert sorted(fleet.registry.data) == left


@pytest.mark.parametrize(
    "entry",
    [
        "alice",
        "@example.test",
        "*@example.test",
        "alice@",
        "alice@*.test",
        "alice@example.test bob@example.test",
        "alice@example.test;bob@example.test",
        "Alice <alice@example.test>",
        "alice@@example.test",
        "alice@example..test",
        "\u212aim@example.test",
    ],
)
def test_what_is_no_address_stops_the_worker(entry: str) -> None:
    env = {"WORKER_BEARER_TOKEN": WORKER_BEARER, "JWT_ADMIN_EMAILS": f"bob@example.test, {entry}"}
    with pytest.raises(ValueError, match=r"^JWT_ADMIN_EMAILS .* number 2 is none$") as refusal:
        CloudflareConfig.from_env(env)
    assert entry not in str(refusal.value)
