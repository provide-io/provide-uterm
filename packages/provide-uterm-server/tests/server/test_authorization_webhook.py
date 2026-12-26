#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A policy engine that says no, and one that says nothing."""

from __future__ import annotations

import asyncio
import json
import time
from typing import Any
from unittest import mock

import httpx2
import pytest

from provide.uterm.server import _http
from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider, unanswered
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config_schema_session import SessionDefinition
from provide.uterm.server.webhook_signing import build_webhook_signature

ALICE = Principal("alice", tenant_id="acme", roles=frozenset({"operator"}), scopes=frozenset({"*"}))
SESSION = SessionDefinition(session_id="s1")
KEY = "a-key-that-the-engine-has-as-well"


def _engine(answer: Any, *, secret: str | None = None) -> WebhookAuthorizationProvider:
    """One that answers with *answer*: a status and a body, or something that is raised."""
    provider = WebhookAuthorizationProvider("https://policy.invalid/", secret)
    if isinstance(answer, BaseException):
        post = mock.AsyncMock(side_effect=answer)
    else:
        status, body, headers = (*answer, {})[:3]
        post = mock.AsyncMock(return_value=_http.Answer(status, body, httpx2.Headers(headers)))
    provider._post = post  # type: ignore[method-assign]
    return provider


async def _ask_everything(provider: WebhookAuthorizationProvider) -> list[Any]:
    return [
        await provider.is_admin(ALICE),
        await provider.capabilities_for(ALICE),
        await provider.resolve_browser_role(ALICE, SESSION),
    ]


NOTHING = [False, frozenset(), "viewer"]


@pytest.mark.parametrize(
    ("answer", "why"),
    [
        ((500, b"{}"), "status 500"),
        ((403, b'{"allow":true}'), "status 403"),
        ((200, b"not json"), "JSONDecodeError"),
        ((200, b"[]"), "AttributeError"),
        (OSError("away"), "OSError"),
        (httpx2.ReadTimeout("slow"), "ReadTimeout"),
    ],
)
async def test_no_answer_is_a_no_that_can_be_told_from_one(answer: Any, why: str) -> None:
    provider = _engine(answer)
    # Whoever does not listen gets the no alone.
    assert await _ask_everything(provider) == NOTHING
    with unanswered() as questions:
        assert await _ask_everything(provider) == NOTHING
    assert questions == [f"admin: {why}", f"capabilities: {why}", f"resolve_role: {why}"]


@pytest.mark.parametrize("body", [b"{}", b'{"allow":false}', b'{"allow":"yes"}'])
async def test_a_no_is_an_answer(body: bytes) -> None:
    with unanswered() as questions:
        assert await _ask_everything(_engine((200, body))) == NOTHING
    assert questions == []


async def test_a_yes_is_an_answer() -> None:
    body = json.dumps({"allow": True, "capabilities": ["session.read"], "role": "Admin"}).encode()
    with unanswered() as questions:
        assert await _ask_everything(_engine((200, body))) == [True, frozenset({"session.read"}), "admin"]
    assert questions == []


async def test_what_the_engine_did_not_sign_is_no_answer() -> None:
    body, now = b'{"allow":true}', str(time.time())
    signed = {"X-Uterm-Timestamp": now, "X-Uterm-Signature": build_webhook_signature(KEY, body, now)}
    with unanswered() as questions:
        assert await _engine((200, body, signed), secret=KEY).is_admin(ALICE) is True
        assert questions == []
        assert await _engine((200, body), secret=KEY).is_admin(ALICE) is False
    assert questions == ["admin: signature"]


async def test_everybody_listens_for_themselves() -> None:
    away = _engine(OSError("away"))

    async def one(times: int) -> int:
        with unanswered() as questions:
            for _ in range(times):
                await away.is_admin(ALICE)
                await asyncio.sleep(0)
        return len(questions)

    with unanswered() as mine:
        assert await asyncio.gather(one(1), one(2)) == [1, 2]
        assert mine == []
        await away.is_admin(ALICE)
    assert len(mine) == 1
