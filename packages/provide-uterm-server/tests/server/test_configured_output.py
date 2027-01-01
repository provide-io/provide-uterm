#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Hosted output selection and the cross-language webhook contract."""

import json
from pathlib import Path
from unittest.mock import AsyncMock

import pytest
from httpx2 import Response

from provide.uterm.server.app import create_server_app
from provide.uterm.server.bridge.hub.ext import PolicyContext, WebhookOutputPolicyGate
from provide.uterm.server.bridge.hub.redaction import StreamRedactor
from provide.uterm.server.config import default_server_config
from provide.uterm.server.config_schema import GovernanceConfig

CASES = json.loads((Path(__file__).parents[3] / "provide-uterm-ts/testdata/output_policy.json").read_text())


@pytest.mark.asyncio
async def test_output_gate_is_independent_of_input() -> None:
    cfg = default_server_config()
    cfg.governance = GovernanceConfig.model_validate({"output_policy": "default"})
    app = create_server_app(cfg, api_only=True)
    gate = app.state.uterm_hub._output_policy_gate
    rules = await gate.get_redaction_rules(PolicyContext(worker_id="w"))
    assert StreamRedactor(rules).redact(CASES["sample"]) == CASES["default"]


def test_mutated_webhook_without_endpoint_cannot_silently_disable_redaction() -> None:
    cfg = default_server_config()
    cfg.governance.output_policy = "webhook"
    with pytest.raises(ValueError, match="output_policy_webhook_url"):
        create_server_app(cfg, api_only=True)


def test_output_webhook_options_are_separate() -> None:
    cfg = default_server_config()
    cfg.governance = GovernanceConfig.model_validate(
        {
            "output_policy": "webhook",
            "output_policy_webhook_url": "https://policy.example/output",
            "output_policy_webhook_timeout_s": 0.3,
        }
    )
    app = create_server_app(cfg, api_only=True)
    gate = app.state.uterm_hub._output_policy_gate
    assert isinstance(gate, WebhookOutputPolicyGate)
    assert gate.url == cfg.governance.output_policy_webhook_url
    assert gate.timeout == 0.3


@pytest.mark.asyncio
async def test_output_policy_corpus(monkeypatch: pytest.MonkeyPatch) -> None:
    gate = WebhookOutputPolicyGate(url="https://policy.example/output")
    answers = [Response(200, json=row["answer"]) for row in CASES["answers"]]
    monkeypatch.setattr(gate, "_post", AsyncMock(side_effect=answers))
    for row in CASES["answers"]:
        rules = await gate.get_redaction_rules(PolicyContext(worker_id="w"))
        assert StreamRedactor(rules).redact(CASES["sample"]) == row.get("text", CASES["default"])
