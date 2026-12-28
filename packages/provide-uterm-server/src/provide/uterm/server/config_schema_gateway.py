#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The SSH gateways a server lets people log in through (``docs/decisions/ard-ssh-gateway-login.md``).

What a gateway's settings need of the rest of the configuration is checked at
start, in ``server.app.gateways``.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

from pydantic import model_validator

from provide.uterm.server.config_schema_base import ServerBaseModel

if TYPE_CHECKING:
    from collections.abc import Iterable

    from cryptography.hazmat.primitives.asymmetric.ec import EllipticCurvePublicNumbers

DEFAULT_KEY_MAX_IDLE_DAYS = 30
MAX_KEY_MAX_IDLE_DAYS = 365


class GatewayConfig(ServerBaseModel):
    """One gateway: its name, and the key that proves a pass to be its own."""

    id: str
    public_key: str
    allow_admin: bool = False

    @model_validator(mode="after")
    def _validate_gateway(self) -> GatewayConfig:
        check_gateway(self.id, self.public_key)
        return self


def check_gateway(gateway_id: str, public_key: str) -> None:
    """Refuse a gateway whose name or key cannot be used. No error quotes the key."""
    # Not imported with the module: a program that configures no gateway needs no ``cryptography``.
    from provide.uterm.server.gateway_pass import is_gateway_id, load_gateway_key

    if not is_gateway_id(gateway_id):
        raise ValueError(
            "auth.gateways: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; "
            f"got: {gateway_id[:80]!r}"
        )  # fmt: skip
    try:
        load_gateway_key(public_key)
    except ValueError as exc:
        raise ValueError(f"auth.gateways: public_key of {gateway_id!r} {exc}") from None


def check_gateways(gateways: Iterable[GatewayConfig]) -> None:
    """Refuse two gateways with one name, or with one key: a pass would not say which made it."""
    from provide.uterm.server.gateway_pass import load_gateway_key

    ids: set[str] = set()
    keys: dict[EllipticCurvePublicNumbers, str] = {}
    for gateway in gateways:
        if gateway.id in ids:
            raise ValueError(f"auth.gateways: the id {gateway.id!r} is there twice")
        ids.add(gateway.id)
        # The numbers and not the text: PEM can be written in many ways.
        numbers = load_gateway_key(gateway.public_key).public_numbers()
        if numbers in keys:
            raise ValueError(f"auth.gateways: {keys[numbers]!r} and {gateway.id!r} have the same public_key")
        keys[numbers] = gateway.id


def check_key_max_idle_days(days: int) -> int:
    if not 1 <= days <= MAX_KEY_MAX_IDLE_DAYS:
        raise ValueError(f"auth.ssh_key_max_idle_days must be 1 to {MAX_KEY_MAX_IDLE_DAYS}, got: {days}")
    return days
