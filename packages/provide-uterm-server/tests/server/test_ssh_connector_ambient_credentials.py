#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A hosted SSH session authenticates with its own credentials and no others.

The connector runs as the server's user, whose ``~/.ssh`` keys, ssh-agent and
Kerberos tickets belong to the operator rather than to whoever made the session.
"""

from __future__ import annotations

import asyncio
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

asyncssh = pytest.importorskip("asyncssh")

from provide.uterm.server.connectors.ssh import SshSessionConnector

if TYPE_CHECKING:
    from collections.abc import AsyncIterator

LOOPBACK = "127.0.0.1"


class _Upstream(asyncssh.SSHServer):
    """Refuses everyone, remembering which keys it was offered."""

    def __init__(self, offered: list[str]) -> None:
        self._offered = offered

    def begin_auth(self, _username: str) -> bool:
        return True

    def public_key_auth_supported(self) -> bool:
        return True

    def validate_public_key(self, _username: str, key: Any) -> bool:
        self._offered.append(key.get_fingerprint())
        return False


@pytest.fixture
async def ambient(monkeypatch: pytest.MonkeyPatch) -> AsyncIterator[dict[str, Any]]:
    """A server user with a default key on disk and an agent in the environment."""
    agent_calls: list[int] = []

    async def _agent(_reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        agent_calls.append(1)
        writer.close()

    # AF_UNIX paths are short, and tmp_path is not.
    with tempfile.TemporaryDirectory(prefix="ut") as home:
        key = asyncssh.generate_private_key("ssh-ed25519")
        ssh_dir = Path(home) / ".ssh"
        ssh_dir.mkdir()
        (ssh_dir / "id_ed25519").write_bytes(key.export_private_key())
        agent = await asyncio.start_unix_server(_agent, path=str(Path(home) / "agent"))
        monkeypatch.setenv("HOME", home)
        monkeypatch.setenv("SSH_AUTH_SOCK", str(Path(home) / "agent"))
        async with agent:
            yield {"fingerprint": key.get_fingerprint(), "agent_calls": agent_calls}


async def _offered(**config: Any) -> list[str]:
    offered: list[str] = []
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    async with asyncssh.listen(
        LOOPBACK, 0, server_host_keys=[host_key], server_factory=lambda: _Upstream(offered)
    ) as upstream:
        connector = SshSessionConnector(
            "s", "S", {"host": LOOPBACK, "port": upstream.get_port(), "insecure_no_host_check": True, **config}
        )
        with pytest.raises(asyncssh.PermissionDenied):
            await connector.start()
    return offered


async def test_no_configured_key_offers_no_key(ambient: dict[str, Any]) -> None:
    assert await _offered() == []
    assert ambient["agent_calls"] == []


async def test_only_the_configured_key_is_offered(ambient: dict[str, Any]) -> None:
    key = asyncssh.generate_private_key("ssh-ed25519")
    assert await _offered(client_key=key) == [key.get_fingerprint()]
    assert ambient["agent_calls"] == []


async def test_the_servers_kerberos_ticket_is_not_used(monkeypatch: pytest.MonkeyPatch) -> None:
    seen: list[str] = []
    monkeypatch.setattr("asyncssh.connection.GSSClient", lambda host, *_a: seen.append(host))
    await _offered()
    assert seen == []
