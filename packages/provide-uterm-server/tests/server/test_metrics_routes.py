#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The metrics need a login like every route under ``/api``; no setting says otherwise."""

from __future__ import annotations

import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.config_schema_security import SecurityConfig

_IDP = {"identity_provider": "webhook", "webhook_idp_url": "https://idp.example/who", "webhook_idp_secret": "k" * 40}
CORPUS = Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "metricsroutes_golden.json"


def test_there_is_no_setting_for_it() -> None:
    assert not [name for name in SecurityConfig.model_fields if "metrics" in name]
    with pytest.raises(ValueError) as refused:
        config_from_mapping({"security": {"metrics_require_auth": True}})
    assert "security.metrics_require_auth" in str(refused.value.__cause__)


@pytest.mark.parametrize("path", ["/api/metrics", "/api/metrics/prometheus"])
def test_the_login_that_an_identity_webhook_vouches_for_is_enough(
    path: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config = config_from_mapping({"auth": {"mode": "webhook", "worker_bearer_token": "w" * 40, **_IDP}})
    config.recording.directory = tmp_path
    app = create_server_app(config, api_only=True)
    knows = AsyncMock(return_value=Principal(subject_id="vera", roles=frozenset({"viewer"})))
    monkeypatch.setattr(app.state.uterm_idp, "resolve_principal", knows)
    client = TestClient(app)
    assert client.get(path).status_code == 200
    knows.return_value = None
    assert client.get(path).status_code == 401


def test_the_corpus_says_who_reads_them() -> None:
    rows: list[Any] = [SimpleNamespace(**row) for row in json.loads(CORPUS.read_text("utf-8"))["rows"]]
    reads = {(row.mode, row.api_keys, row.caller) for row in rows if row.status == 200}
    assert reads == {
        *((mode, keys, "a login") for mode in ("jwt", "dev_token", "header", "webhook") for keys in (True, False)),
        *((mode, True, "a viewer's key") for mode in ("jwt", "dev_token", "header", "api_key")),
    }
    assert {row.status for row in rows} == {200, 401}
