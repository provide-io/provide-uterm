#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What of a URL may be shown."""

from __future__ import annotations

import pytest
from provide.uterm.shown_url import shown_url


@pytest.mark.parametrize(
    ("url", "left_out", "masked"),
    [
        ("wss://h.example:8443/ws", "wss://h.example:8443/ws", "wss://h.example:8443/ws"),
        ("wss://u:p@h.example/ws?t=1#f", "wss://h.example/ws", "wss://***@h.example/ws?***#***"),
        ("wss://u:p@[::1]:8443", "wss://[::1]:8443", "wss://***@[::1]:8443"),
        ("wss://u:pass/word@h.example/", "***", "***"),
        ("wss://u:12/word@h.example/", "***", "***"),
        ("wss://u:12?word@h.example/", "***", "***"),
        ("wss://u:12#word@h.example/", "***", "***"),
        ("wss://u/x:word@h.example/", "***", "***"),
    ],
)
def test_credentials_are_left_out_or_masked(url: str, left_out: str, masked: str) -> None:
    assert shown_url(url) == left_out
    assert shown_url(url, mask="***") == masked
