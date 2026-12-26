#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for who may read the server's metrics.

`GET /api/metrics` and `GET /api/metrics/prometheus` need a login like every
route under `/api`: any will do, that of a viewer or an API key with the scope
`viewer`, in every authentication mode. No setting opens or closes them.

A row is one request: `mode` is `auth.mode`, `api_keys` is
`auth.api_keys_enabled`, and `caller` says what the request carries. With
`auth.mode = "webhook"` the identity webhook alone says who somebody is, and it
knows the login. `a login` is a viewer's, but for `dev_token`, whose own token is an
admin's; in the mode `api_key` a token is no login.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_metricsroutes_golden.py
"""

from __future__ import annotations

import json
import os
import tempfile
import time
from pathlib import Path
from typing import Any
from unittest import mock

import jwt

OUT = Path(__file__).with_name("metricsroutes_golden.json")
SECRET = "k" * 40
MODES: dict[str, dict[str, Any]] = {
    "jwt": {},
    "dev_token": {},
    "header": {"header_mode_acknowledged": True},
    "api_key": {},
    "webhook": {
        "identity_provider": "webhook",
        "webhook_idp_url": "https://idp.example/who",
        "webhook_idp_secret": SECRET,
    },
}
PATHS = ("/api/metrics", "/api/metrics/prometheus")


async def _known(_provider: Any, connection: Any) -> Any:
    """The answer of an identity webhook that knows one login."""
    from provide.uterm.server.bridge.identity import Principal

    if connection.headers.get("authorization") != "Bearer vera":
        return None
    return Principal(subject_id="vera", roles=frozenset({"viewer"}))


def _login(mode: str, home: str) -> dict[str, str]:
    if mode == "header":
        return {"X-Uterm-Principal": "vera", "X-Uterm-Role": "viewer"}
    if mode == "webhook":
        return {"Authorization": "Bearer vera"}
    if mode == "dev_token":
        return {"Authorization": f"Bearer {(Path(home) / 'dev_token').read_text(encoding='utf-8').strip()}"}
    now = int(time.time())
    claims = {"iss": "provide-uterm", "aud": "provide-uterm-server", "iat": now, "nbf": now, "exp": now + 600}
    token = jwt.encode({"sub": "vera", "roles": ["viewer"], **claims}, SECRET, algorithm="HS256")
    return {"Authorization": f"Bearer {token}"}


def _rows(home: str, mode: str, *, api_keys: bool) -> list[dict[str, Any]]:
    from starlette.testclient import TestClient

    from provide.uterm.server import create_server_app
    from provide.uterm.server.config import config_from_mapping

    auth = {"mode": mode, "worker_bearer_token": "w" * 40, "api_keys_enabled": api_keys, **MODES[mode]}
    if mode != "webhook":
        auth["jwt_public_key_pem"] = SECRET
    config = config_from_mapping({"auth": auth})
    config.profiles.directory = Path(home) / "profiles"
    config.recording.directory = Path(home) / "recordings"
    app = create_server_app(config, api_only=True)
    raw_key, _record = app.state.uterm_api_key_store.create_for_tenant(
        "acme", "monitoring", scopes=frozenset({"viewer"})
    )
    callers = {
        "nobody": {},
        "a made-up token": {"Authorization": "Bearer nobody.knows.it"},
        "a made-up key": {"X-API-Key": "nobody-knows-it"},
        "a login": _login(mode, home),
        "a viewer's key": {"X-API-Key": raw_key},
        "a viewer's key as a bearer token": {"Authorization": f"Bearer {raw_key}"},
    }
    client = TestClient(app, raise_server_exceptions=False)
    client.headers.clear()
    return [
        {
            "mode": mode,
            "api_keys": api_keys,
            "caller": caller,
            "path": path,
            "status": client.get(path, headers=headers).status_code,
        }
        for caller, headers in callers.items()
        for path in PATHS
    ]


def _corpus(home: str) -> dict[str, Any]:
    with mock.patch("provide.uterm.server.auth_webhook.WebhookIdentityProvider.resolve_principal", _known):
        rows = [row for mode in MODES for api_keys in (True, False) for row in _rows(home, mode, api_keys=api_keys)]
    return {"rows": rows}


def main() -> None:
    with tempfile.TemporaryDirectory() as home:
        # The server writes under these; it must never find the operator's own.
        isolated = {
            "HOME": home,
            "XDG_CACHE_HOME": f"{home}/cache",
            "XDG_CONFIG_HOME": f"{home}/config",
            "UTERM_DEV_TOKEN_PATH": f"{home}/dev_token",
        }
        with mock.patch.dict(os.environ, isolated):
            corpus = _corpus(home)
    OUT.write_text(json.dumps(corpus, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['rows'])} rows)")


if __name__ == "__main__":
    main()
