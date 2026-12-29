#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A WebSocket that cannot be opened says so without the credentials in its URL."""

from __future__ import annotations

import traceback

import pytest
from websockets.exceptions import InvalidProxy, InvalidURI

from provide.uterm.client.control_ws import connect_async_ws

_PASSWORD = "hunter2"  # pragma: allowlist secret


def _said_by(exc: BaseException | None) -> str:
    said = "".join(traceback.format_exception(exc))
    while exc is not None:
        said += f"{exc!r} {exc}"
        exc = exc.__cause__ or exc.__context__
    return said


@pytest.mark.parametrize(
    ("url", "shown"),
    [
        (f"http://user:{_PASSWORD}@h.example/ws?token={_PASSWORD}", "http://h.example/ws"),
        (f"ws://user:{_PASSWORD}/x@h.example/ws", "***"),
        (f"http://user:12/{_PASSWORD}@h.example/ws", "***"),
        (f"ws://user:{_PASSWORD}@[::1/ws", "***"),
    ],
)
async def test_a_refused_url_is_shown_without_them(url: str, shown: str) -> None:
    with pytest.raises(InvalidURI) as refused:
        async with connect_async_ws(url):
            pytest.fail("it is no WebSocket URL")
    assert str(refused.value).startswith(f"{shown} isn't a valid URI: ")
    assert _PASSWORD not in _said_by(refused.value)


async def test_so_is_the_proxy_the_environment_names(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("no_proxy", "")
    for name in ("ws_proxy", "socks_proxy", "https_proxy", "http_proxy", "all_proxy"):
        monkeypatch.setenv(name, f"http://user:{_PASSWORD}@proxy.example:1/path")
    with pytest.raises(InvalidProxy) as refused:
        async with connect_async_ws("ws://h.example/ws"):
            pytest.fail("there is no such proxy")
    assert str(refused.value) == "http://proxy.example:1/path isn't a valid proxy: path is meaningless"
    assert _PASSWORD not in _said_by(refused.value)


@pytest.mark.parametrize(
    ("status", "expected"),
    [
        (99, None),
        (100, "HTTP 100"),
        (299, "HTTP 299"),
        (300, "WebSocket upgrade redirect refused: HTTP 300"),
        (399, "WebSocket upgrade redirect refused: HTTP 399"),
        (400, "HTTP 400"),
        (599, "HTTP 599"),
        (600, None),
        ("private-status", None),
    ],
)
def test_upgrade_diagnostics_are_built_only_from_valid_http_statuses(status: int | str, expected: str | None) -> None:
    from unittest.mock import MagicMock

    from websockets.exceptions import InvalidStatus, SecurityError

    from provide.uterm.transports.ws_dial import upgrade_refusal

    response = MagicMock(status_code=status, reason_phrase="private-reason")
    refused = InvalidStatus(response)
    wrapped = SecurityError("private-message")
    wrapped.__cause__ = refused
    assert upgrade_refusal(refused) == expected
    assert upgrade_refusal(wrapped) == expected
    assert upgrade_refusal(ValueError("private-message")) is None
