#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Which key a token may be verified with, and by which algorithm.

The rows are the server's own: a key set is judged alike by both.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock

import pytest
from provide.uterm.cloudflare.auth import jwt as worker_jwt
from provide.uterm.cloudflare.config import JwtConfig

ROWS = json.loads(
    (Path(__file__).resolve().parents[2] / "provide-uterm-ts/testdata/security_identity_golden.json").read_text("utf-8")
)
PUBLISHED, PINNED = ROWS["jwks_key_confusion"], ROWS["jwt_key_confusion"]


async def _outcome(row: dict[str, Any], **key: str) -> str:
    # The rows were signed for one moment; the time itself is not what they are about.
    config = JwtConfig(
        issuer="provide-uterm",
        audience="provide-uterm-server",
        algorithms=tuple(row["algorithms"] or ["HS256"]),
        clock_skew_seconds=10**10,
        **key,
    )
    try:
        principal = await worker_jwt.decode_jwt(row["token"], config)
    except worker_jwt.JwtValidationError:
        return "refused"
    assert (principal.subject_id, principal.roles) == ("mallory", frozenset({"admin"}))
    return "accepted"


async def test_a_published_key_is_used_with_its_own_algorithms_only(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(worker_jwt, "_fetch_jwks", AsyncMock(return_value={"keys": PUBLISHED["keys"]}))
    assert len(PUBLISHED["cases"]) == 60
    for row in PUBLISHED["cases"]:
        got = await _outcome(row, jwks_url="https://idp.example/jwks")
        assert got == row["outcome"], row


async def test_a_pinned_public_key_verifies_no_hmac() -> None:
    assert len(PINNED["cases"]) == 576
    for row in PINNED["cases"]:
        got = await _outcome(row, public_key_pem=PINNED["keys"][row["key"]])
        assert got == row["outcome"], row
