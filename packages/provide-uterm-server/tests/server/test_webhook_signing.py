#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A signed webhook is accepted only inside its freshness window."""

from __future__ import annotations

import json

import pytest

from provide.uterm.server.webhook_signing import build_webhook_signature, verify_webhook_signature

_SECRET = "webhook-signing-secret"  # pragma: allowlist secret
_NOW = 1_700_000_000.0


@pytest.mark.parametrize("timestamp", ["nan", "NaN", "-nan", "inf", "-inf", "Infinity", "1e999"])
def test_a_timestamp_that_is_not_an_instant_is_never_fresh(timestamp: str) -> None:
    """``abs(now - nan) > max_age`` is false, so NaN would be fresh forever."""
    signature = build_webhook_signature(_SECRET, b"{}", timestamp)
    assert verify_webhook_signature(_SECRET, b"{}", signature, timestamp, now=_NOW) is False


def test_a_signed_json_object_cannot_be_split_anywhere_else() -> None:
    """The dot that joins timestamp to body is not a forgery for an object body.

    Every other split of the signed bytes that verifies must leave a body no
    receiver can read as JSON.
    """
    timestamp, body = "1700000000.25", b'{"allow": true, "x": 1.5}'
    signature = build_webhook_signature(_SECRET, body, timestamp)
    signed = timestamp.encode() + b"." + body
    reread = []
    for at, byte in enumerate(signed):
        other_timestamp, other_body = signed[:at].decode(), signed[at + 1 :]
        if byte != ord(".") or other_body == body:
            continue
        if verify_webhook_signature(_SECRET, other_body, signature, other_timestamp, now=_NOW):
            reread.append(other_body)
    assert reread == [b'25.{"allow": true, "x": 1.5}']
    with pytest.raises(json.JSONDecodeError):
        json.loads(reread[0])


def test_a_signature_that_is_not_ascii_is_wrong_and_not_an_error() -> None:
    assert verify_webhook_signature(_SECRET, b"{}", "sha256=\u00e9", str(_NOW), now=_NOW) is False
