#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Where a session's object may send a request that somebody else named the address of."""

from __future__ import annotations

from urllib.parse import urlsplit


def leads_inside(url: str) -> bool:
    """Whether *url* names an address that is not on the internet, however it is spelt.

    An address is judged by the guard that the hosted server's connections go
    through. Where a name leads to cannot be asked here. Cloudflare connects a
    Worker to no private address.
    """
    # Imported here: deployment validates this module before the vendored
    # packages can be imported.
    from provide.uterm.server._net import addresses_in_host
    from provide.uterm.server.egress import assert_ip_allowed

    try:
        parsed = urlsplit(url)
        host = parsed.hostname or ""
        # fetch reads a backslash as a slash, so that the host ends there.
        if "\\" in parsed.netloc:
            return True
        addresses = addresses_in_host(host)
        for address in addresses:
            assert_ip_allowed(address, block_private=True)
    except ValueError:
        return True
    # A name of a single part is one of the network that asks for it.
    return not addresses and "." not in host.removesuffix(".")
