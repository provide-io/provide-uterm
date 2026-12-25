#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session's own configuration cannot reach the server's key files or skip host keys."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

import pytest

asyncssh = pytest.importorskip("asyncssh")

from provide.uterm.server.connectors.ssh import SshSessionConnector

if TYPE_CHECKING:
    from pathlib import Path


def _connector(**config: Any) -> SshSessionConnector:
    return SshSessionConnector("s", "S", {"host": "h", "known_hosts": "/k", **config})


@pytest.fixture
def server_key(tmp_path: Path) -> Path:
    """A private key on the server's own disk."""
    path = tmp_path / "id_ed25519"
    path.write_bytes(asyncssh.generate_private_key("ssh-ed25519").export_private_key())
    return path


@pytest.mark.parametrize("wrap", [str, lambda p: str(p).encode(), lambda p: [str(p)], lambda p: [[str(p), str(p)]]])
@pytest.mark.parametrize("key", ["client_key", "client_keys", "client_key_data"])
def test_a_key_file_on_the_server_cannot_be_named(server_key: Path, key: str, wrap: Any) -> None:
    with pytest.raises(ValueError, match=f"connector_config.{key} must be private key material") as refused:
        _connector(**{key: wrap(server_key)})
    # The refusal is reported to whoever wrote the config; it quotes nothing back.
    assert str(server_key) not in str(refused.value)


@pytest.mark.parametrize("encode", [str, str.encode])
def test_key_material_is_accepted_under_every_name(encode: Any) -> None:
    keys = [asyncssh.generate_private_key("ssh-ed25519") for _ in range(4)]
    pems = [encode(key.export_private_key().decode()) for key in keys]
    connector = _connector(client_keys=[pems[0], None, pems[1]], client_key=pems[2], client_key_data=pems[3])
    assert [k.get_fingerprint() for k in connector._client_keys] == [k.get_fingerprint() for k in keys]


def test_a_single_key_needs_no_list_and_a_loaded_key_is_kept() -> None:
    key = asyncssh.generate_private_key("ssh-ed25519")
    assert _connector(client_keys=key)._client_keys == [key]


@pytest.mark.parametrize("value", ["false", "true", "no", 1, [True], {"why": "testing"}])
def test_only_boolean_true_skips_the_host_key_check(value: object) -> None:
    with pytest.raises(ValueError, match="requires known_hosts"):
        SshSessionConnector("s", "S", {"host": "h", "insecure_no_host_check": value})
