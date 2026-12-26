#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a server needs before people may log in to it through an SSH gateway."""

from __future__ import annotations

from typing import TYPE_CHECKING

from provide.uterm.control.plane.sqlite.connection import resolve_database_path
from provide.uterm.server.app.auth import _is_loopback_host

if TYPE_CHECKING:
    from provide.uterm.server.models import ServerConfig


def _validate_gateways(config: ServerConfig) -> None:
    """Refuse a server that could not keep what it promises a gateway.

    A pass names the server it is for, so the server has to know its own
    address for certain; and a key that is forgotten at a restart is one that
    could be registered again by somebody else.
    """
    if not config.auth.gateways:
        return
    from provide.uterm.server.gateway_pass import is_safe_origin, pass_audience

    server = config.server
    if not server.names_public_address:
        raise ValueError(
            "auth.gateways needs server.public_base_url written out: a gateway's pass names the server "
            "it is for (--host and --port replace the address by one that is made up)"
        )
    try:
        origin = pass_audience(server.public_base_url)
    except ValueError as exc:
        raise ValueError(f"auth.gateways: server.public_base_url {exc}") from None
    if not is_safe_origin(origin):
        raise ValueError("auth.gateways needs server.public_base_url to be https, unless its host is loopback")
    if _is_loopback_host(server.host):
        return
    plane = config.control_plane
    if plane.backend != "sqlite" or resolve_database_path(str(plane.database_url)) == ":memory:":
        raise ValueError(
            "auth.gateways on a non-loopback bind needs control_plane.backend='sqlite' with a "
            "control_plane.database_url on disk: registered keys must survive a restart"
        )
