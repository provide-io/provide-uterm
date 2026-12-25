#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A governance gate acts on an answer only when the webhook signed it."""

from __future__ import annotations

import time
from typing import Any

import pytest
from httpx2 import Response

from provide.uterm.server.bridge.hub.ext import (
    BehavioralThresholds,
    ConnectionHeuristics,
    PolicyContext,
    WebhookBehavioralAuditGate,
    WebhookFanOutPolicyGate,
    WebhookOutputPolicyGate,
    WebhookPolicyGate,
)
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules
from provide.uterm.server.webhook_signing import build_webhook_signature
from tests.helpers import http_mock

URL = "https://fleet.example.com/policy"
SECRET = "shhh"  # pragma: allowlist secret
ALLOW = b'{"action":"allow","rules":[]}'
CONTEXT = PolicyContext(worker_id="w1")


def _signed(secret: str, body: bytes = ALLOW, age: float = 0.0) -> dict[str, str]:
    timestamp = str(time.time() - age)
    return {
        "X-Uterm-Timestamp": timestamp,
        "X-Uterm-Signature": build_webhook_signature(secret, body, timestamp),
    }


async def _ask(kind: str, **options: Any) -> Any:
    """What the gate makes of the mocked answer: an action, or the redaction rules."""
    if kind == "input":
        return (await WebhookPolicyGate(URL, **options).intercept_input("ls", CONTEXT)).action
    if kind == "fanout":
        return (await WebhookFanOutPolicyGate(URL, **options).intercept_fanout("ls", CONTEXT)).action
    if kind == "output":
        return await WebhookOutputPolicyGate(URL, **options).get_redaction_rules(CONTEXT)
    heuristics = ConnectionHeuristics(cps=1.0, jitter=0.0, timestamp=0.0)
    gate = WebhookBehavioralAuditGate(URL, fail_open=kind == "behavioral, failing open", **options)
    return (await gate.audit_connection(heuristics, CONTEXT, BehavioralThresholds())).action


GATES = ["input", "fanout", "behavioral", "behavioral, failing open", "output"]


@pytest.mark.parametrize("kind", GATES)
@pytest.mark.parametrize(
    "headers",
    [{}, _signed("another-secret"), _signed(SECRET, b'{"action":"deny"}'), _signed(SECRET, age=3600)],
    ids=["unsigned", "another secret", "another body", "stale"],
)
@http_mock.mock
async def test_an_unproven_answer_is_refused(kind: str, headers: dict[str, str]) -> None:
    http_mock.post(URL).mock(return_value=Response(200, content=ALLOW, headers=headers))
    assert await _ask(kind, secret=SECRET) == (default_rules() if kind == "output" else "deny")


@pytest.mark.parametrize("kind", GATES)
@http_mock.mock
async def test_a_signed_answer_is_taken(kind: str) -> None:
    http_mock.post(URL).mock(return_value=Response(200, content=ALLOW, headers=_signed(SECRET)))
    assert await _ask(kind, secret=SECRET) == ([] if kind == "output" else "allow")


@pytest.mark.parametrize("kind", GATES)
@http_mock.mock
async def test_without_a_secret_there_is_nothing_to_verify(kind: str) -> None:
    http_mock.post(URL).mock(return_value=Response(200, content=ALLOW))
    assert await _ask(kind) == ([] if kind == "output" else "allow")
