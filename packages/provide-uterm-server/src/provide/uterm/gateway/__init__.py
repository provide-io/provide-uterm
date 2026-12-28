#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The ways into a terminal server for those who have no browser.

:class:`TelnetWsGateway`
    Raw TCP listener → WebSocket client.  Traditional telnet clients connect
    on a plain TCP port; the gateway opens a WebSocket to the upstream server
    and pipes both directions.  It asks nobody who they are.

The SSH gateway, ``uterm gateway``
    Lets people in to the sessions of a uterm server with the SSH keys they
    have registered there: :mod:`~provide.uterm.gateway.ssh_server` and
    ``docs/decisions/ard-ssh-gateway-login.md``.

The first needs the ``[cli]`` extra, the second ``[gateway]``.

Example — serve telnet clients against a WS game endpoint::

    gateway = TelnetWsGateway("wss://warp.provide.io/ws/terminal")
    server = await gateway.start("127.0.0.1", 2112)
    await server.serve_forever()
"""

from provide.uterm.gateway._gateway import (
    _delete_token,
    _handle_ws_control,
    _normalize_crlf,
    _pipe_ws,
    _read_token,
    _strip_iac,
    _tcp_to_ws,
    _write_token,
    _ws_to_tcp,
)
from provide.uterm.gateway._telnet_gateway import TelnetWsGateway

__all__ = [
    "TelnetWsGateway",
    "_delete_token",
    "_handle_ws_control",
    "_normalize_crlf",
    "_pipe_ws",
    "_read_token",
    "_strip_iac",
    "_tcp_to_ws",
    "_write_token",
    "_ws_to_tcp",
]
