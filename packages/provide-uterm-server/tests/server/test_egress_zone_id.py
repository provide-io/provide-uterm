#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An IPv6 zone id does not make a metadata address a different address."""

from __future__ import annotations

from unittest.mock import AsyncMock

import pytest

from provide.uterm.server import egress
from provide.uterm.server.egress import EgressBlockedError

_ZONED = ["fd00:ec2::254%1", "fd00:ec2::254%eth0", "::ffff:169.254.169.254%1"]


@pytest.mark.parametrize("address", _ZONED)
def test_zoned_peer_is_blocked(address: str) -> None:
    with pytest.raises(EgressBlockedError, match="metadata"):
        egress.assert_ip_allowed(address, block_private=False)


@pytest.mark.parametrize("address", _ZONED)
async def test_zoned_connector_target_is_blocked(address: str) -> None:
    with pytest.raises(EgressBlockedError, match="metadata"):
        await egress.assert_connector_target_allowed(address, block_private=False)


async def test_a_name_resolving_to_a_zoned_address_is_blocked(monkeypatch: pytest.MonkeyPatch) -> None:
    for resolver in ("_resolve_host", "_resolve_cached"):
        monkeypatch.setattr(egress, resolver, AsyncMock(return_value=("fd00:ec2::254%1",)))
    with pytest.raises(EgressBlockedError, match="metadata"):
        await egress.assert_connector_target_allowed("metadata.example", block_private=False)
    with pytest.raises(EgressBlockedError, match="metadata"):
        await egress.assert_webhook_target_allowed("https://metadata.example/decide")


@pytest.mark.parametrize("url", ["http://[fd00:ec2::254%251]/token", "http://[fd00:ec2::254%eth0]/token"])
async def test_zoned_webhook_target_is_blocked(url: str) -> None:
    with pytest.raises(EgressBlockedError, match="metadata"):
        await egress.assert_webhook_target_allowed(url)


def test_a_zoned_link_local_peer_is_still_an_internal_address() -> None:
    egress.assert_ip_allowed("fe80::1%1", block_private=False)
    with pytest.raises(EgressBlockedError, match="internal"):
        egress.assert_ip_allowed("fe80::1%1", block_private=True)
