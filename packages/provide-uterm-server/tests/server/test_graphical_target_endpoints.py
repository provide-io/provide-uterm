#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a graphical target stores can be read back, and what it is not told stays untold."""

from __future__ import annotations

from typing import TYPE_CHECKING

import pytest

from provide.uterm.server.graphical_targets import (
    GraphicalTargetDefinition,
    GraphicalTargetError,
    GraphicalTargetErrorCode,
    InMemoryGraphicalTargetRegistry,
    parse_litevirt_endpoint,
    parse_rfb_endpoint,
    scope_for_tenant,
)

if TYPE_CHECKING:
    from collections.abc import Callable


@pytest.mark.parametrize(("protocol", "parse"), [("rfb", parse_rfb_endpoint), ("litevirt", parse_litevirt_endpoint)])
@pytest.mark.parametrize(
    ("given", "stored"),
    [
        ("[::1]:5900", "[::1]:5900"),
        ("[2001:DB8::1]:1", "[2001:db8::1]:1"),
        ("[fe80::1%en0]:5900", "[fe80::1%en0]:5900"),
        ("vm.example:5900", "vm.example:5900"),
        ("192.0.2.10:5900", "192.0.2.10:5900"),
    ],
)
def test_a_stored_endpoint_is_one_its_own_parser_reads(
    protocol: str, parse: Callable[[str], tuple[str, int]], given: str, stored: str
) -> None:
    target = GraphicalTargetDefinition(target_id="vm1", protocol=protocol, endpoint=given)
    target.validate()
    assert target.endpoint == stored
    assert parse(stored) == parse(given)
    target.validate()
    assert target.endpoint == stored


@pytest.mark.parametrize(
    ("tenant", "code"),
    [("other", GraphicalTargetErrorCode.NOT_FOUND), ("acme", GraphicalTargetErrorCode.IMMUTABLE)],
)
def test_only_its_own_tenant_learns_a_static_target_exists(tenant: str, code: GraphicalTargetErrorCode) -> None:
    registry = InMemoryGraphicalTargetRegistry()
    registry.add_static(GraphicalTargetDefinition(target_id="seed", tenant_id="acme", protocol="memory"))
    scope, _ = scope_for_tenant(tenant)
    assert scope is not None

    def refusal(target_id: str) -> GraphicalTargetError:
        with pytest.raises(GraphicalTargetError) as refused:
            registry.update(scope, GraphicalTargetDefinition(target_id=target_id, tenant_id=tenant, protocol="memory"))
        return refused.value

    assert refusal("seed").code is code
    if tenant == "other":
        assert refusal("seed").message == refusal("never-existed").message
