#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what a connector may be told to do.

Whoever creates a session chooses its connector configuration, so everything
here is attacker-chosen input to a process that holds the server's own network
position and files.

* ``egress_zone_ids``: whether the always-on metadata block (``permissive``)
  and the internal-address block (``strict``) refuse an IPv6 literal carrying a
  zone id. The zone names an interface, not another destination.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_security_connectors_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from provide.uterm.server import egress

OUT = Path(__file__).with_name("security_connectors_golden.json")

ZONED_ADDRESSES = [
    "fd00:ec2::254",
    "fd00:ec2::254%1",
    "fd00:ec2::254%eth0",
    "FD00:EC2:0::254%lo",
    "::ffff:169.254.169.254%1",
    "64:ff9b::169.254.169.254%1",
    "fd00:ec2::253%1",
    "fe80::1%1",
    "2001:4860:4860::8888%1",
]


def _blocked(address: str, *, block_private: bool) -> bool:
    try:
        egress.assert_ip_allowed(address, block_private=block_private)
    except egress.EgressBlockedError:
        return True
    return False


def _zone_case(address: str) -> dict[str, Any]:
    return {
        "address": address,
        "permissive_blocked": _blocked(address, block_private=False),
        "strict_blocked": _blocked(address, block_private=True),
    }


def main() -> None:
    corpus = {
        "egress_zone_ids": [_zone_case(address) for address in ZONED_ADDRESSES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
