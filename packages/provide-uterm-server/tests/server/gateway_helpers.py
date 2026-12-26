#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A whole server with two SSH gateways, and a clock that only the test moves."""

from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest import mock

from cryptography.hazmat.primitives.serialization import load_pem_private_key
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app, factory_impl, gateways
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.gateway_pass import make_pass, pass_audience

if TYPE_CHECKING:
    from collections.abc import Callable

    from fastapi import FastAPI

KEYS = json.loads(
    (Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "gatewaypass_golden.json").read_text("utf-8")
)["keys"]
PUBLIC_URL = "https://uterm.example.com"
WORKER_TOKEN = "test-bearer-token-32-chars-long-x"
NOW = 1_800_000_000.0
#: No pass is good in the first seconds after a start.
STARTED_AT = NOW - 10
DAY = 86_400
PERSON_ADDRESS = "192.0.2.7"


def key_line(name: str) -> str:
    """The line of an Ed25519 key that only this name gives. Nobody holds its private half."""
    blob = b"".join(len(part).to_bytes(4) + part for part in (b"ssh-ed25519", hashlib.sha256(name.encode()).digest()))
    return f"ssh-ed25519 {base64.b64encode(blob).decode()} {name}"


def fingerprint(name: str) -> str:
    blob = base64.b64decode(key_line(name).split()[1])
    return "SHA256:" + base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")


def person(subject: str, role: str = "operator", tenant: str | None = "acme") -> dict[str, str]:
    """The headers of somebody who signed in at the proxy in front of the server."""
    headers = {"x-uterm-principal": subject, "x-uterm-role": role}
    return headers if tenant is None else headers | {"x-uterm-tenant": tenant}


def session(session_id: str, visibility: str = "operator", **settings: Any) -> dict[str, Any]:
    return {
        "session_id": session_id,
        "display_name": f"The {session_id}",
        "connector_type": "shell",
        "visibility": visibility,
        "auto_start": False,
        "tenant_id": "acme",
        **settings,
    }


SESSIONS = [
    session("public", "public"),
    session("operators"),
    session("alices", "private", presence=True, owner="alice"),
    session("nobodys", "private"),
]


def logins_by_the_clock(clock: Callable[[], float]) -> Any:
    """Within this, a server is built whose gateway logins go by *clock*."""
    build = gateways._build_gateway_logins
    return mock.patch.object(factory_impl, "_build_gateway_logins", lambda *wired: build(*wired, clock=clock))


class Server:
    """``office`` brings no admins, ``branch`` does. ``audited`` is what was written to the audit trail."""

    def __init__(self, *, auth: dict[str, Any] | None = None, **config: Any) -> None:
        self.now = STARTED_AT
        self.audited: list[dict[str, Any]] = []
        settings = {
            "server": {"host": "127.0.0.1", "public_base_url": PUBLIC_URL},
            "auth": {
                "mode": "header",
                "header_mode_acknowledged": True,
                "worker_bearer_token": WORKER_TOKEN,
                "gateways": [
                    {"id": "office", "public_key": KEYS["office"]["public_pem"]},
                    {"id": "branch", "public_key": KEYS["branch"]["public_pem"], "allow_admin": True},
                ],
            }
            | (auth or {}),
            "sessions": SESSIONS,
        } | config
        with logins_by_the_clock(lambda: self.now):
            self.app: FastAPI = create_server_app(config_from_mapping(settings), api_only=True)
        self.now = NOW
        self.client = TestClient(self.app)
        # The suite signs every client in as an admin (``conftest_part1.py``).
        for header in ("authorization", "x-uterm-principal", "x-uterm-role"):
            self.client.headers.pop(header, None)

    def __enter__(self) -> Server:
        def audit(action: str, **event: Any) -> None:
            self.audited.append({"action": action, **event})

        self._patches = [
            mock.patch("provide.uterm.server.gateway_login.audit_event", audit),
            mock.patch("provide.uterm.server.routes.ssh_keys.audit_event", audit),
        ]
        for patch in self._patches:
            patch.start()
        self.client.__enter__()
        return self

    def __exit__(self, *exc: object) -> None:
        self.client.__exit__(None, None, None)
        for patch in self._patches:
            patch.stop()

    @property
    def logins(self) -> Any:
        return self.app.state.uterm_gateway_logins

    def make_pass(self, act: str, key: str = "laptop", *, gateway: str = "office", **said: Any) -> dict[str, str]:
        """The header of a request that *gateway* makes for the holder of *key*."""
        signer: Any = load_pem_private_key(KEYS[gateway]["private_pem"].encode(), None)
        claims = {
            "gateway": gateway,
            "audience": pass_audience(PUBLIC_URL),
            "act": act,
            "fingerprint": fingerprint(key),
            "address": PERSON_ADDRESS,
            "now": self.now,
        }
        return {"authorization": make_pass(signer, **(claims | said))}

    def add_key(self, who: dict[str, str], key: str = "laptop", **payload: Any) -> Any:
        body = {"public_key": key_line(key), "name": key} | payload
        return self.client.post("/api/ssh-keys", json=body, headers=who)

    def known(self, key: str = "laptop", **said: Any) -> bool:
        answer = self.client.post("/api/gateway/key", headers=self.make_pass("key", key, **said))
        assert answer.status_code == 200, answer.text
        known: bool = answer.json()["known"]
        return known

    def sessions(self, key: str = "laptop", **said: Any) -> Any:
        return self.client.get("/api/gateway/sessions", headers=self.make_pass("sessions", key, **said))

    def open(self, session_id: str, key: str = "laptop", **said: Any) -> Any:
        """The terminal socket of *session_id*, as a context manager."""
        headers = self.make_pass("open", key, **({"session_id": session_id} | said))
        return self.client.websocket_connect(f"/ws/browser/{session_id}/term", headers=headers)

    def events(self, *actions: str) -> list[dict[str, Any]]:
        return [event for event in self.audited if event["action"] in actions]
