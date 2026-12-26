#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the logins a server hands out.

* ``principal_cookie``: a page leaves its reader's name in ``auth.principal_cookie``.
  ``set`` is the value it sends for the reader ``subject``, as it stands in the
  ``Set-Cookie`` header: percent-encoded UTF-8 for everything but printable ASCII,
  and for ``%`` itself, and then quoted the way Python quotes a cookie. ``read``
  is who a server in ``header`` mode takes the bearer of just that cookie for. A
  surrogate that stands alone is no character, and comes back as a question mark.
* ``api_key``: the answer to ``POST /api/keys`` with ``body``, by an admin whose
  token has ``tenant`` as its ``tenant_id`` claim (null: no such claim). A key
  belongs to its creator's tenant, and one of nobody's would log in nowhere, so
  there is none. ``logs_in`` is the status of ``GET /api/sessions`` with the key
  that was made, null if none was.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python packages/provide-uterm-ts/testdata/gen_serverlogins_golden.py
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
from starlette.requests import Request
from starlette.testclient import TestClient

from provide.uterm.server.auth import LocalIdentityProvider
from provide.uterm.server.models import AuthConfig

OUT = Path(__file__).with_name("serverlogins_golden.json")
SECRET = "a-signing-secret-that-is-long-enough"  # noqa: S105  # pragma: allowlist secret

SUBJECTS = [
    "alice",
    "alice@example.com",
    "Alice Example",
    'a"b\\c;d,e=f',
    "50%",
    "%41",
    "a+b",
    "J\u00fcrgen",
    "\u0141ukasz",
    "\u65e5\u672c\u8a9e",
    "\U0001f600",
    "two\nlines",
    "nul\x00",
    "tab\tbed",
    "esc\x1b[31m",
    "del\x7f",
    "c1\x9b",
    "\ud800",
    " spaces around ",
]


def _client(**auth: Any) -> TestClient:
    from provide.uterm.server.app import create_server_app
    from provide.uterm.server.config import config_from_mapping

    jwt_mode = {"mode": "jwt", "jwt_public_key_pem": SECRET, "jwt_algorithms": ["HS256"]}
    return TestClient(create_server_app(config_from_mapping({"auth": {**jwt_mode, **auth}})))


def _token(subject: str, **claims: Any) -> dict[str, str]:
    now = int(time.time())
    who = {"sub": subject, "roles": ["admin"], "iss": "provide-uterm", "aud": "provide-uterm-server"}
    signed = jwt.encode({**who, "iat": now, "nbf": now, "exp": now + 600, **claims}, SECRET, algorithm="HS256")
    return {"Authorization": f"Bearer {signed}"}


def _principal_cookies() -> list[dict[str, Any]]:
    pages = _client(worker_bearer_token="w" * 40)
    readers = LocalIdentityProvider(AuthConfig(mode="header"))
    rows = []
    for subject in SUBJECTS:
        answer = pages.get("/app/", headers=_token(subject))
        answer.raise_for_status()
        (cookie,) = (line for line in answer.headers.get_list("set-cookie") if line.startswith("uterm_principal="))
        value = cookie.split("; HttpOnly")[0].removeprefix("uterm_principal=")
        pages.cookies.clear()
        back = Request({"type": "http", "headers": [(b"cookie", f"uterm_principal={value}".encode())]})
        read = readers._principal_from_header_auth(back.headers, back.cookies)
        rows.append({"subject": subject, "set": value, "read": read.subject_id})
    return rows


KEYS: list[tuple[str | None, dict[str, Any]]] = [
    *((tenant, {"name": "k", "scopes": ["viewer"]}) for tenant in ("acme", " acme ", None, "", "  ")),
    ("acme", {"name": "k", "scopes": ["admin"], "expires_in_s": 60}),
    (None, {"name": "k", "scopes": ["admin"], "expires_in_s": 60}),
    (None, {"name": "k", "scopes": ["admin"], "tenant_id": "acme"}),
    (None, {"name": "k", "scopes": []}),
    (None, {"scopes": ["viewer"]}),
]


def _api_keys() -> list[dict[str, Any]]:
    client = _client(worker_bearer_token="w" * 40, api_keys_enabled=True)
    rows = []
    for tenant, body in KEYS:
        claims = {} if tenant is None else {"tenant_id": tenant}
        answer = client.post("/api/keys", json=body, headers=_token("alice", **claims))
        told = answer.json()
        logs_in = client.get("/api/sessions", headers={"X-API-Key": told["key"]}).status_code if "key" in told else None
        shown = {"detail": told.get("detail"), "tenant_id": told.get("tenant_id"), "logs_in": logs_in}
        rows.append({"tenant": tenant, "body": body, "status": answer.status_code, **shown})
    return rows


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
            corpus = {"principal_cookie": _principal_cookies(), "api_key": _api_keys()}
    OUT.write_text(json.dumps(corpus, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
