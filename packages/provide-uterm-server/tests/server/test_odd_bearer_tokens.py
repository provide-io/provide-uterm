#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A header may hold any byte, and a token that is not ASCII is a wrong token like another."""

from __future__ import annotations

from typing import Any, cast

import pytest
from fastapi.testclient import TestClient
from starlette.testclient import WebSocketDenialResponse

from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping


@pytest.mark.parametrize("path", ["/ws/worker/s1/term", "/tunnel/s1"])
@pytest.mark.parametrize("token", ["another", "r\u00e9sum\u00e9", "\u00ff"])
def test_a_worker_with_a_wrong_token_is_refused_plainly(path: str, token: str) -> None:
    config = config_from_mapping(
        {
            "auth": {
                "mode": "jwt",
                "jwt_public_key_pem": "k" * 40,
                "jwt_algorithms": ["HS256"],
                "worker_bearer_token": "w" * 40,
            }
        }
    )
    headers: Any = {"Authorization": f"Bearer {token}".encode("latin-1")}
    client = TestClient(create_server_app(config, api_only=True))
    with (
        pytest.raises(WebSocketDenialResponse) as refused,
        client.websocket_connect(path, headers=cast("Any", headers)),
    ):
        pytest.fail("the token is wrong")
    assert refused.value.status_code == 401
