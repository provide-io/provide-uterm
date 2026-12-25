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
* ``ssh_credentials``: what an SSH session authenticates with when the server's
  own user has a default key in ``~/.ssh`` (``server-default``) and an ssh-agent.
  ``keys`` names the public keys offered; neither the agent nor Kerberos may be
  asked, whatever the session configures.
* ``vnc_upstream``: which address the human VNC relay dials for a caller of
  ``tenant`` naming ``target_id``. Another tenant's target is absent, the
  connector egress guard runs before the dial, and the dial goes to an address
  the guard saw (``dialled``) rather than to the name again.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_security_connectors_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import socket
import tempfile
from pathlib import Path
from typing import Any
from unittest import mock

import asyncssh

from provide.uterm.server import egress
from provide.uterm.server.connectors.ssh import SshSessionConnector
from provide.uterm.server.graphical_targets import GraphicalTargetDefinition, InMemoryGraphicalTargetRegistry
from provide.uterm.server.vnc_upstream import make_vnc_upstream_factory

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


RESOLVER = {
    "console.acme.example": ["93.184.216.34"],
    "rebound.acme.example": ["93.184.216.34", "169.254.169.254"],
    "inside.acme.example": ["10.0.0.7"],
    "nowhere.acme.example": [],
}

VNC_TARGETS = [
    {"target_id": "acme-public", "tenant_id": "acme", "protocol": "rfb", "endpoint": "console.acme.example:5900"},
    {"target_id": "acme-inside", "tenant_id": "acme", "protocol": "rfb", "endpoint": "inside.acme.example:5901"},
    {"target_id": "acme-metadata", "tenant_id": "acme", "protocol": "rfb", "endpoint": "169.254.169.254:80"},
    {"target_id": "acme-rebound", "tenant_id": "acme", "protocol": "rfb", "endpoint": "rebound.acme.example:5900"},
    {"target_id": "acme-nowhere", "tenant_id": "acme", "protocol": "rfb", "endpoint": "nowhere.acme.example:5900"},
    {"target_id": "acme-memory", "tenant_id": "acme", "protocol": "memory"},
    {"target_id": "globex-public", "tenant_id": "globex", "protocol": "rfb", "endpoint": "93.184.216.35:5900"},
]

# (tenant, target id, block_private).
VNC_CALLS: list[tuple[str | None, str | None, bool]] = [
    ("acme", "acme-public", False),
    ("acme", "acme-public", True),
    ("acme", "globex-public", False),
    ("globex", "globex-public", False),
    ("globex", "acme-public", False),
    ("", "acme-public", False),
    (None, "acme-public", False),
    ("acme", None, False),
    ("acme", "missing", False),
    ("acme", "acme-memory", False),
    ("acme", "acme-metadata", False),
    ("acme", "acme-rebound", False),
    ("acme", "acme-nowhere", False),
    ("acme", "acme-inside", False),
    ("acme", "acme-inside", True),
]


async def _vnc_case(tenant: str | None, target_id: str | None, block_private: bool) -> dict[str, Any]:
    registry = InMemoryGraphicalTargetRegistry()
    for target in VNC_TARGETS:
        registry.add_static(GraphicalTargetDefinition(**target))
    dialled: list[str] = []

    async def resolve(host: str) -> tuple[str, ...]:
        return tuple(RESOLVER[host])

    def connect(address: tuple[str, int], _timeout: float) -> socket.socket:
        dialled.append(f"{address[0]}:{address[1]}")
        return mock.MagicMock(spec=socket.socket)

    factory = make_vnc_upstream_factory(registry, block_private=block_private, create_connection=connect)
    with mock.patch.object(egress, "_resolve_host", resolve):
        streams = await factory("worker", target_id, tenant)
    assert (streams is None) == (not dialled)
    return {
        "tenant": tenant,
        "target_id": target_id,
        "block_private": block_private,
        "dialled": dialled[0] if dialled else None,
    }


# (name, configured password, names of the configured keys).
SSH_CREDENTIALS: list[tuple[str, str | None, list[str]]] = [
    ("nothing configured", None, []),
    ("a password", "session-password", []),  # pragma: allowlist secret
    ("one key", None, ["session-a"]),
    ("two keys and a password", "session-password", ["session-a", "session-b"]),  # pragma: allowlist secret
]


async def _ssh_case(name: str, password: str | None, key_names: list[str]) -> dict[str, Any]:
    keys = {key: asyncssh.generate_private_key("ssh-ed25519") for key in ("server-default", "session-a", "session-b")}
    named = {key.public_data: key_name for key_name, key in keys.items()}
    config: dict[str, Any] = {"host": "upstream.invalid", "insecure_no_host_check": True}
    if password is not None:
        config["password"] = password
    if key_names:
        config["client_keys"] = [keys[key].export_private_key().decode() for key in key_names]
    connect = mock.AsyncMock(side_effect=ConnectionRefusedError)
    with tempfile.TemporaryDirectory() as home:
        directory = Path(home) / ".ssh"
        directory.mkdir()
        (directory / "id_ed25519").write_bytes(keys["server-default"].export_private_key())
        with (
            mock.patch.dict(os.environ, {"HOME": home, "SSH_AUTH_SOCK": str(Path(home) / "agent")}),
            mock.patch("asyncssh.connect", connect),
        ):
            try:
                await SshSessionConnector("sess-1", "Demo", config).start()
            except ConnectionRefusedError:
                pass
            # What asyncssh itself makes of the arguments, ambient state and all.
            options = asyncssh.SSHClientConnectionOptions(**connect.call_args.kwargs)
    return {
        "name": name,
        "password": password,
        "client_keys": key_names,
        "offered": {
            "password": options.password,
            "keys": [named[pair.public_data] for pair in options.client_keys or []],
            "agent": bool(options.agent_path),
            "kerberos": bool(options.gss_host),
        },
    }


def main() -> None:
    corpus = {
        "egress_zone_ids": [_zone_case(address) for address in ZONED_ADDRESSES],
        "ssh_credentials": [asyncio.run(_ssh_case(*case)) for case in SSH_CREDENTIALS],
        "vnc_upstream": {
            "resolver": RESOLVER,
            "targets": VNC_TARGETS,
            "cases": [asyncio.run(_vnc_case(*call)) for call in VNC_CALLS],
        },
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
