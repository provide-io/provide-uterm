#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Quick-connect signs in with the credential it was given and shows it to nobody."""

from __future__ import annotations

import logging
from typing import Any

import pytest
from fastapi.testclient import TestClient

from provide.uterm.server import create_server_app, default_server_config
from provide.uterm.server.config_schema import SessionDefinition
from provide.uterm.server.connector_secrets import masked_connector_config

ADMIN = {"x-uterm-principal": "alice", "x-uterm-role": "admin"}
PASSWORD = "super-secret-pw"  # pragma: allowlist secret


def _app() -> Any:
    config = default_server_config()
    config.auth.mode = "header"
    config.auth.header_mode_acknowledged = True
    config.auth.worker_bearer_token = "x" * 40
    return create_server_app(config, api_only=True)


def test_the_connector_receives_the_real_password(
    monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    built: list[dict[str, Any]] = []

    def _build(_sid: str, _name: str, _type: str, config: dict[str, Any]) -> Any:
        built.append(config)
        raise RuntimeError("not dialling in a test")

    monkeypatch.setattr("provide.uterm.server.runtime.build_connector", _build)
    app = _app()
    with caplog.at_level(logging.DEBUG), TestClient(app) as client:
        response = client.post(
            "/api/connect",
            json={"connector_type": "ssh", "host": "93.184.216.34", "password": PASSWORD, "known_hosts": "/k"},
            headers=ADMIN,
        )
        assert response.status_code == 200, response.text
        session_id = response.json()["session_id"]
        status = client.get(f"/api/sessions/{session_id}", headers=ADMIN).text
        definition = client.portal.call(app.state.uterm_registry.get_definition, session_id)  # type: ignore[union-attr]
    # The default configuration starts a session of its own, whose connector may come first.
    assert [config["password"] for config in built if "host" in config][:1] == [PASSWORD]
    assert PASSWORD not in response.text + status + repr(definition) + str(definition) + caplog.text


def test_every_credential_a_connector_takes_is_masked() -> None:
    config = {
        "host": "h",
        "port": 22,
        "username": "alice",
        "password": "a",  # pragma: allowlist secret
        "passphrase": "b",
        "secret": "c",  # pragma: allowlist secret
        "token": "d",
        "client_key": "e",
        "client_keys": ["f"],
        "client_key_data": "g",
        "client_key_path": "h",
    }
    masked = masked_connector_config(config)
    assert masked == {**dict.fromkeys(config, "***"), "host": "h", "port": 22, "username": "alice"}
    assert config["password"] == "a"  # pragma: allowlist secret


FEED = "wss://user:pw@feed.example:8443/s?token=x#frag"  # pragma: allowlist secret


@pytest.mark.parametrize(
    ("url", "shown"),
    [
        (FEED, "wss://***@feed.example:8443/s?***#***"),
        ("ws://feed.example/s", "ws://feed.example/s"),
        ("ws://[broken/s?token=x", "***"),
        ([FEED], "***"),
    ],
)
def test_a_url_keeps_only_what_is_not_a_credential(url: object, shown: str) -> None:
    assert masked_connector_config({"url": url}) == {"url": shown}


def test_a_definition_does_not_print_its_credentials() -> None:
    definition = SessionDefinition(session_id="s", connector_type="ssh", connector_config={"password": PASSWORD})
    assert PASSWORD not in repr(definition)
    assert "'password': '***'" in repr(definition)
    assert definition.connector_config == {"password": PASSWORD}


@pytest.mark.parametrize("ttl", ["soon", "", [], {}, True, "nan", "3600.5"])
def test_an_unreadable_tunnel_ttl_is_a_422(ttl: object) -> None:
    client = TestClient(_app(), raise_server_exceptions=False)
    response = client.post("/api/tunnels", json={"ttl_s": ttl}, headers=ADMIN)
    assert (response.status_code, response.json()) == (422, {"detail": "ttl_s must be a whole number"})


def test_an_infinite_tunnel_ttl_is_a_422() -> None:
    client = TestClient(_app(), raise_server_exceptions=False)
    response = client.post("/api/tunnels", content=b'{"ttl_s": 1e999}', headers=ADMIN)
    assert response.status_code == 422


def test_a_null_tunnel_ttl_is_the_default() -> None:
    client = TestClient(_app(), raise_server_exceptions=False)
    assert client.post("/api/tunnels", json={"ttl_s": None}, headers=ADMIN).status_code == 200
