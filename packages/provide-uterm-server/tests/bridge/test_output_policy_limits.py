#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Output policies reject ambiguous configuration and fall back safely under load."""

from __future__ import annotations

import asyncio
import secrets
from unittest.mock import AsyncMock, Mock

import pytest

from provide.uterm.server.bridge.hub.ext import PolicyContext, RedactionRule, WebhookOutputPolicyGate
from provide.uterm.server.bridge.hub.redaction_defaults import default_rules
from provide.uterm.server.config_schema_governance import GovernanceConfig

_ENDPOINT = "https://policy.invalid/rules"


@pytest.mark.parametrize(
    ("options", "error"),
    [
        ({"output_policy": "webhook"}, "requires output_policy_webhook_url"),
        ({"output_policy": "webhook", "output_policy_webhook_url": " "}, "requires output_policy_webhook_url"),
        (
            {"output_policy": "webhook", "output_policy_webhook_url": _ENDPOINT, "output_policy_webhook_secret": " "},
            "must not be blank",
        ),
        ({"output_policy": "default", "output_policy_webhook_url": _ENDPOINT}, "must be webhook"),
        ({"output_policy_webhook_secret": secrets.token_urlsafe(16)}, "must be webhook"),
        ({"output_policy_webhook_timeout_s": 0}, "timeout_s"),
        ({"output_policy_webhook_timeout_s": 61}, "timeout_s"),
    ],
)
def test_output_policy_invalid_settings(options: dict[str, object], error: str) -> None:
    with pytest.raises(ValueError, match=error):
        GovernanceConfig.model_validate(options)


def test_output_policy_timeout_upper_bound() -> None:
    cfg = GovernanceConfig(
        output_policy="webhook", output_policy_webhook_url=_ENDPOINT, output_policy_webhook_timeout_s=60
    )
    assert cfg.output_policy_webhook_timeout_s == 60


async def test_output_policy_bounded_requests(monkeypatch: pytest.MonkeyPatch) -> None:
    """Exclude unencodable requests, evict only finished entries and drain on close."""
    gate = WebhookOutputPolicyGate(_ENDPOINT)
    first = asyncio.Event()
    loaded = asyncio.Event()
    reached = 0

    async def request(payload: dict[str, object]) -> Mock:
        nonlocal reached
        reached += 1
        if reached == 256:
            loaded.set()
        if payload["worker_id"] == "0":
            await first.wait()
        elif payload["worker_id"] != "next":
            await asyncio.Event().wait()
        answer = Mock(status_code=200)
        answer.json.return_value = {"rules": [{"pattern": "sample"}]}
        return answer

    post = AsyncMock(side_effect=request)
    monkeypatch.setattr(gate, "_post", post)
    jobs = []
    try:
        invalid = PolicyContext(worker_id="invalid", metadata={"value": object()})
        assert await gate.get_redaction_rules(invalid) == default_rules()
        post.assert_not_awaited()
        jobs.extend(asyncio.create_task(gate.get_redaction_rules(PolicyContext(worker_id=str(i)))) for i in range(256))
        await asyncio.wait_for(loaded.wait(), 5)
        next_worker = PolicyContext(worker_id="next")
        assert await gate.get_redaction_rules(next_worker) == default_rules()
        assert post.await_count == 256
        first.set()
        expected = [RedactionRule(pattern="sample")]
        assert await asyncio.wait_for(jobs[0], 2) == expected
        assert await gate.get_redaction_rules(next_worker) == expected
        assert await gate.get_redaction_rules(next_worker) == expected
        assert post.await_count == 257
        assert len(gate._answers) == 256
    finally:
        await gate.aclose()
        await asyncio.gather(*jobs, return_exceptions=True)
    await gate.aclose()
    assert not gate._answers
    assert all(job.cancelled() for job in jobs[1:])
