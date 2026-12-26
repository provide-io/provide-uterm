#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The identity webhook's answer is taken for what it says, or not at all."""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, patch

import httpx2
import pytest

from provide.uterm.server.auth_webhook import WebhookIdentityProvider
from provide.uterm.server.bridge.identity import Principal

ALICE = {"subject_id": "alice"}


async def _who(answer: Any) -> tuple[Principal | None, str]:
    """Who *answer* makes the caller, and what the audit says of a refusal."""
    provider = WebhookIdentityProvider("https://idp.example/who", require_signed_response=False)
    caller: Any = SimpleNamespace(headers={}, cookies={})
    with (
        patch("provide.uterm.server._http.send_checked", AsyncMock(return_value=_answer(answer))),
        patch("provide.uterm.server.auth.audit_event") as audit,
    ):
        principal = await provider.resolve_principal(caller)
    return principal, audit.call_args.kwargs["detail"]["error"] if audit.called else ""


def _answer(value: Any) -> Any:
    response = httpx2.Response(200, content=json.dumps(value).encode())
    return SimpleNamespace(ok=True, status_code=200, headers=response.headers, content=response.content)


async def test_everything_it_says() -> None:
    answer = {
        **ALICE,
        "tenant_id": "acme",
        "roles": ["Operator", "guest"],
        "scopes": ["a"],
        "claims": {"b": 1},
        "display_name": "Alice",
    }
    principal, _ = await _who(answer)
    assert principal == Principal(
        subject_id="alice",
        tenant_id="acme",
        roles=frozenset({"operator"}),
        scopes=frozenset({"a"}),
        claims={"b": 1},
        display_name="Alice",
    )


@pytest.mark.parametrize("answer", [ALICE, {**ALICE, "display_name": None}, {**ALICE, "roles": ["guest"]}])
async def test_what_it_does_not_say(answer: dict[str, Any]) -> None:
    principal, _ = await _who(answer)
    assert principal == Principal(subject_id="alice", roles=frozenset({"viewer"}))


@pytest.mark.parametrize("tenant", ["", " ", " acme", "acme/x", ".acme", "t" * 129, 7, True, ["acme"], {"id": "acme"}])
async def test_a_tenant_that_is_none(tenant: Any) -> None:
    """Taking it for no tenant would let the caller in among those who have none."""
    answer = {**ALICE, "tenant_id": tenant}
    assert await _who(answer) == (None, "webhook IdP response tenant_id must be the id of a tenant")


@pytest.mark.parametrize("answer", [[], [ALICE], "alice", None, 7])
async def test_an_answer_that_is_no_object(answer: Any) -> None:
    assert await _who(answer) == (None, "webhook IdP response is not a JSON object")


@pytest.mark.parametrize("subject", ["", " ", None, 7, True, ["alice"]])
async def test_a_subject_that_is_none(subject: Any) -> None:
    refused = (None, "webhook IdP response subject_id must be a name")
    assert await _who({"subject_id": subject}) == refused
    assert await _who({}) == refused


@pytest.mark.parametrize("name", ["roles", "scopes"])
@pytest.mark.parametrize("value", [None, "admin", 7, {"admin": True}, ["admin", 7], ["admin", None], [["admin"]]])
async def test_a_list_that_is_none(name: str, value: Any) -> None:
    """``"scopes": "read"`` were the four scopes r, e, a and d; ``{"admin": true}`` made an admin."""
    assert await _who({**ALICE, name: value}) == (None, f"webhook IdP response {name} must be a list of strings")


@pytest.mark.parametrize("claims", [None, [], [["a", 1]], "a", 7])
async def test_claims_that_are_none(claims: Any) -> None:
    assert await _who({**ALICE, "claims": claims}) == (None, "webhook IdP response claims must be an object")


@pytest.mark.parametrize("name", [7, ["Alice"], {"en": "Alice"}])
async def test_a_display_name_that_is_none(name: Any) -> None:
    refused = (None, "webhook IdP response display_name must be a string")
    assert await _who({**ALICE, "display_name": name}) == refused
