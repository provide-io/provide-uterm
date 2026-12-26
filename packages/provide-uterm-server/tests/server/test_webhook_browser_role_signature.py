#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser role is taken from the policy webhook only when the webhook signed it."""

from __future__ import annotations

import time
from unittest.mock import MagicMock

import pytest
from httpx2 import Response

from provide.uterm.server.authorization_webhook import WebhookAuthorizationProvider
from provide.uterm.server.webhook_signing import build_webhook_signature

from ..helpers import http_mock  # noqa: TID252

URL = "https://fleet.example.com/policy"
SECRET = "shhh"  # pragma: allowlist secret
BODY = b'{"role": "admin"}'


def _signed(secret: str, body: bytes = BODY) -> dict[str, str]:
    timestamp = str(time.time())
    return {
        "X-Uterm-Timestamp": timestamp,
        "X-Uterm-Signature": build_webhook_signature(secret, body, timestamp),
    }


async def _role(headers: dict[str, str], **options: object) -> str:
    http_mock.post(URL).mock(return_value=Response(200, content=BODY, headers=headers))
    provider = WebhookAuthorizationProvider(URL, **options)
    principal = MagicMock(subject_id="alice", tenant_id=None, roles=["viewer"])
    return await provider.resolve_browser_role(principal, MagicMock(session_id="s1", tenant_id=None))


@pytest.mark.parametrize(
    "headers",
    [{}, _signed("another-secret"), _signed(SECRET, b'{"role": "viewer"}')],
    ids=["unsigned", "signed with another secret", "a signature over another body"],
)
@http_mock.mock
async def test_an_unproven_role_is_a_viewer(headers: dict[str, str]) -> None:
    assert await _role(headers, secret=SECRET) == "viewer"


@http_mock.mock
async def test_a_signed_role_is_taken() -> None:
    assert await _role(_signed(SECRET), secret=SECRET) == "admin"


@http_mock.mock
async def test_without_a_secret_there_is_nothing_to_verify() -> None:
    assert await _role({}) == "admin"
