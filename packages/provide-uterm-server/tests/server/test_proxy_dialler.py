#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Connecting through the addresses selected for a proxy."""

from unittest.mock import AsyncMock, call

import httpcore2
import pytest

from provide.uterm.server._http import _ProxyDialler


@pytest.mark.parametrize("failure", [httpcore2.ConnectError, httpcore2.ConnectTimeout])
async def test_the_first_successful_address_ends_the_search(failure: type[Exception]) -> None:
    stream = object()
    inner = AsyncMock()
    inner.connect_tcp.side_effect = [failure("unavailable"), stream]
    dialler = _ProxyDialler(inner)
    dialler.addresses = ("192.0.2.1", "192.0.2.2", "192.0.2.3")
    assert await dialler.connect_tcp("proxy.invalid", timeout=3) is stream
    assert inner.connect_tcp.await_args_list == [call(address, timeout=3) for address in dialler.addresses[:2]]
