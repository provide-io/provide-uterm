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

from provide.uterm.server import _http, authorization_webhook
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


async def test_each_policy_question_sends_its_action_and_context() -> None:
    provider = _engine((200, b'{"allow":true}'))
    profile = mock.Mock(profile_id="p1")
    with mock.patch.object(provider, "_check", new_callable=mock.AsyncMock, return_value=True) as check:
        assert await provider.has_capability(ALICE, "session.read") is True
        assert await provider.is_owner(ALICE, SESSION) is True
        assert await provider.can_read_session(ALICE, SESSION) is True
        assert await provider.can_read_recording(ALICE, SESSION) is True
        assert await provider.can_create_session(ALICE) is True
        assert await provider.can_mutate_session(ALICE, SESSION, "session.control.delete") is True
        assert await provider.can_read_profile(ALICE, profile) is True
        assert await provider.can_mutate_profile(ALICE, profile) is True
        assert check.await_args_list == [
            mock.call(ALICE, "session.read"),
            mock.call(ALICE, "session.owner", session_id="s1"),
            mock.call(ALICE, "session.read", session_id="s1"),
            mock.call(ALICE, "session.recording.read", session_id="s1"),
            mock.call(ALICE, "session.control.create"),
            mock.call(ALICE, "session.control.delete", session_id="s1"),
            mock.call(ALICE, "profile.read", profile_id="p1"),
            mock.call(ALICE, "profile.mutate", profile_id="p1"),
        ]


async def test_capability_and_browser_role_questions_have_distinct_payloads() -> None:
    provider = _engine((200, b'{"capabilities":["session.read"],"role":"Operator"}'))
    with mock.patch.object(provider, "_post", wraps=provider._post) as post:
        assert await provider.capabilities_for(ALICE) == frozenset({"session.read"})
        assert await provider.resolve_browser_role(ALICE, SESSION) == "operator"
        assert [json.loads(call.args[0]) for call in post.await_args_list] == [
            {"action": "capabilities", "subject_id": "alice", "tenant_id": "acme"},
            {
                "action": "resolve_role",
                "principal": {"subject_id": "alice", "tenant_id": "acme", "roles": ["operator"]},
                "session_id": "s1",
            },
        ]


async def test_the_policy_transport_sends_compact_json_with_the_configured_client() -> None:
    url, proxy = "https://policy.invalid/", "https://proxy.invalid/"
    with (
        mock.patch.object(_http, "async_client") as client,
        mock.patch.object(_http, "send_checked", new_callable=mock.AsyncMock) as send,
        mock.patch.object(authorization_webhook, "build_webhook_signature", return_value="fixture") as sign,
    ):
        plain = WebhookAuthorizationProvider(url)
        assert plain.require_signed_response is False
        assert plain.timeout == 2.0
        provider = WebhookAuthorizationProvider(url, KEY, timeout_s=7.0, egress_proxy_url=proxy)
        client.assert_called_with(timeout=7.0, route=authorization_webhook.EgressRoute())
        send.return_value = _http.Answer(503, b"", httpx2.Headers())
        assert await provider.can_read_session(ALICE, SESSION) is False
        payload = {
            "principal": {
                "subject_id": "alice",
                "tenant_id": "acme",
                "roles": ["operator"],
                "scopes": ["*"],
                "claims": ALICE.claims,
            },
            "action": "session.read",
            "context": {"session_id": "s1"},
        }
        body = json.dumps(payload, separators=(",", ":")).encode()
        timestamp = sign.call_args.args[2]
        sign.assert_called_once_with(KEY, body, timestamp)
        send.assert_awaited_once_with(
            "POST",
            url,
            timeout=7.0,
            egress_proxy_url=proxy,
            client=client.return_value,
            content=body,
            headers={
                "Content-Type": "application/json",
                "X-Uterm-Timestamp": timestamp,
                "X-Uterm-Signature": "fixture",
            },
        )
