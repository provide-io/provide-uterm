#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A page tells its reader's name in a cookie, whatever characters the name has."""

from __future__ import annotations

import time

import jwt
import pytest
from starlette.requests import Request
from starlette.testclient import TestClient

from provide.uterm.server.app import create_server_app
from provide.uterm.server.auth import LocalIdentityProvider, name_in_cookie
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.models import AuthConfig

SECRET = "a-signing-secret-of-this-test-only"  # pragma: allowlist secret
NAMES = ["alice", "50%", "%41", "J\u00fcrgen", "\u0141ukasz", "two\nlines", "nul\x00", "\U0001f600", 'a"\\;, =@/']
#: A name in the id of a test would not come through a command line whole.
NUMBERS = [str(number) for number in range(len(NAMES))]


@pytest.fixture(scope="module")
def pages() -> TestClient:
    auth = {"mode": "jwt", "jwt_public_key_pem": SECRET, "jwt_algorithms": ["HS256"], "worker_bearer_token": "w" * 40}
    return TestClient(create_server_app(config_from_mapping({"auth": auth})))


@pytest.mark.parametrize("subject", NAMES, ids=NUMBERS)
def test_a_page_is_shown_to_anybody(pages: TestClient, subject: str) -> None:
    """A name with a control character, or one outside Latin-1, was a 500 on every page."""
    now = int(time.time())
    who = {"sub": subject, "iss": "provide-uterm", "aud": "provide-uterm-server", "iat": now, "nbf": now}
    token = jwt.encode({**who, "exp": now + 600, "roles": ["admin"]}, SECRET, algorithm="HS256")
    answer = pages.get("/app/", headers={"Authorization": f"Bearer {token}"})
    assert answer.status_code == 200
    assert any(line.startswith("uterm_principal=") for line in answer.headers.get_list("set-cookie"))


@pytest.mark.parametrize("name", NAMES, ids=NUMBERS)
def test_the_name_comes_back(name: str) -> None:
    sent = name_in_cookie(name)
    assert sent.isascii()
    assert sent.isprintable()
    cookie = "uterm_principal=" + (sent if sent.replace("%", "").isalnum() else f'"{_quoted(sent)}"')
    request = Request({"type": "http", "headers": [(b"cookie", cookie.encode())]})
    provider = LocalIdentityProvider(AuthConfig(mode="header"))
    assert provider._principal_from_header_auth(request.headers, request.cookies).subject_id == name


def _quoted(text: str) -> str:
    escaped = text.replace("\\", "\\\\").replace('"', '\\"')
    return escaped.replace(",", "\\054").replace(";", "\\073")


def test_only_what_a_cookie_cannot_carry_is_written_in_another_way() -> None:
    assert name_in_cookie("Al-ice@example.com/x (1)") == "Al-ice@example.com/x (1)"
    assert name_in_cookie("50% \u0141\n") == "50%25 %C5%81%0A"
    assert name_in_cookie("a\ud800") == "a?"
