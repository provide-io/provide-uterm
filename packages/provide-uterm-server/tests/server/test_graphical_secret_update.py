#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An update of a graphical target says what becomes of the secrets that no answer shows."""

from __future__ import annotations

from typing import Any

import pytest
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.graphical_targets import GraphicalTargetDefinition, scope_for_tenant

HEADERS = {"x-uterm-principal": "u1", "x-uterm-role": "operator", "x-uterm-tenant": "acme"}
TARGET = {"protocol": "rfb", "endpoint": "vm.example:5900"}
SECRETS = {
    "secret": "one",  # pragma: allowlist secret
    "ca_secret_ref": "env:CA",  # pragma: allowlist secret
    "client_cert_secret_ref": "env:CERT",  # pragma: allowlist secret
    "client_key_secret_ref": "env:KEY",  # pragma: allowlist secret
}


@pytest.fixture
def client() -> TestClient:
    auth = {"mode": "header", "header_mode_acknowledged": True, "worker_bearer_token": "w" * 40}
    app = create_server_app(config_from_mapping({"auth": auth}), api_only=True)
    return TestClient(app, headers=HEADERS)


def _create(client: TestClient, **fields: Any) -> str:
    answer = client.post("/api/graphical-targets", json={**TARGET, **fields})
    assert answer.status_code == 201, answer.text
    return str(answer.json()["target_id"])


def _stored(client: TestClient, target_id: str) -> GraphicalTargetDefinition:
    scope, _ = scope_for_tenant("acme")
    assert scope is not None
    target = client.app.state.uterm_graphical_targets.get(scope, target_id)  # type: ignore[attr-defined]
    assert target is not None
    return target


@pytest.mark.parametrize("name", list(SECRETS))
def test_one_left_out_is_no_order_to_delete_it(client: TestClient, name: str) -> None:
    """It was cleared in silence, so whoever renamed a console also locked everybody out of it.

    Kept in silence it would go to whatever new address the update names.
    """
    target_id = _create(client, **{name: SECRETS[name]})
    answer = client.put(f"/api/graphical-targets/{target_id}", json={**TARGET, "display_name": "New"})
    assert answer.status_code == 422
    message = f"{name} is set and not in the update: send it again, or null to remove it"
    assert answer.json()["detail"] == {"code": "graphical_target_invalid", "message": message}
    assert getattr(_stored(client, target_id), name) == SECRETS[name]
    assert _stored(client, target_id).display_name == "graphical-target"


def test_all_that_are_left_out_are_named(client: TestClient) -> None:
    target_id = _create(client, **SECRETS)
    answer = client.put(f"/api/graphical-targets/{target_id}", json={**TARGET, "client_cert_secret_ref": None})
    message = "secret, ca_secret_ref, client_key_secret_ref is set and not in the update"
    assert answer.json()["detail"]["message"].startswith(message)


@pytest.mark.parametrize(("sent", "kept"), [("two", "two"), (None, None)])
def test_one_that_is_named_is_set_or_removed(client: TestClient, sent: str | None, kept: str | None) -> None:
    target_id = _create(client, secret="one")
    assert client.put(f"/api/graphical-targets/{target_id}", json={**TARGET, "secret": sent}).status_code == 200
    assert _stored(client, target_id).secret == kept
