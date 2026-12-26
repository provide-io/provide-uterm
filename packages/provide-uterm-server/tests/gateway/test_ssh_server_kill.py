#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Kill suite of the gateway's SSH server: its parts by themselves, to the letter.

What a real client gets of it is in ``test_ssh_login.py``.
"""

from __future__ import annotations

import asyncio
from types import SimpleNamespace
from typing import Any, cast
from unittest import mock

import asyncssh
import pytest

from provide.uterm.gateway import ssh_server
from provide.uterm.gateway.server_client import Visitor
from provide.uterm.gateway.ssh_server import Allowance, Doorway, GatewayConnection, Shell

ADDRESS = "192.0.2.7"


def _connection(server: Any = None, doorway: Doorway | None = None) -> tuple[GatewayConnection, mock.Mock]:
    connection = GatewayConnection(cast("Any", server), doorway or Doorway())
    conn = mock.Mock()
    conn.get_extra_info.side_effect = {"peername": (ADDRESS, 5), "username": "lobby"}.__getitem__
    return connection, conn


def _shell(environment: dict[bytes, bytes], allowance: Allowance | None = None) -> tuple[Shell, Any]:
    shell = Shell(cast("Any", None), Visitor("SHA256:x", ADDRESS), "lobby", lambda: None, allowance or Allowance())
    channel = mock.Mock()
    shell.connection_made(channel)
    channel.get_terminal_type.return_value = "xterm"
    channel.get_environment_bytes.return_value = environment
    return shell, channel


def test_all_variables_together_have_so_many_bytes() -> None:
    allowance = Allowance()
    assert allowance.take(b"A", b"x" * 511)
    assert allowance.take(b"B", b"x" * 511)
    assert not allowance.take(b"", b"x")


def test_a_shell_keeps_its_variables_until_there_are_too_many() -> None:
    _, channel = _shell({})
    channel._env[b"LANG"] = b"C"
    assert channel._env == {b"LANG": b"C"}
    with (
        mock.patch.object(ssh_server, "logger") as logger,
        pytest.raises(asyncssh.ProtocolError) as raised,
    ):
        channel._env[b"A"] = b"x" * 1024
    assert raised.value.reason == "Too much environment"
    assert logger.mock_calls == [mock.call.warning("gateway_too_much_environment")]
    assert channel._env == {b"LANG": b"C"}


def test_a_new_connection_is_nobodys() -> None:
    connection, _ = _connection()
    assert (connection._address, connection._offered) == ("", "")


def test_one_connection_too_many_is_cut_off_and_said() -> None:
    doorway = Doorway()
    for _ in range(ssh_server.MAX_WAITING_PER_ADDRESS):
        assert doorway.come(ADDRESS)
    connection, conn = _connection(doorway=doorway)
    with mock.patch.object(ssh_server, "logger") as logger:
        connection.connection_made(conn)
    assert logger.mock_calls == [mock.call.warning("gateway_too_many_connections address=%s", ADDRESS)]
    conn.abort.assert_called_once_with()
    # It was not let in, and so gives nothing back.
    connection.connection_lost(None)
    assert not doorway.come(ADDRESS)


async def test_one_key_too_many_ends_the_connection() -> None:
    connection, conn = _connection()
    connection.connection_made(conn)
    connection._known = {str(number): False for number in range(ssh_server.MAX_KEYS_TRIED)}
    key = asyncssh.generate_private_key("ssh-ed25519")
    assert await connection.validate_public_key("lobby", key) is False
    assert conn.disconnect.mock_calls == [
        mock.call(asyncssh.DISC_NO_MORE_AUTH_METHODS_AVAILABLE, "Too many authentication failures")
    ]
    assert len(connection._known) == ssh_server.MAX_KEYS_TRIED


async def test_a_key_opens_nothing_while_the_server_is_still_asked() -> None:
    answer = asyncio.get_running_loop().create_future()
    connection, conn = _connection(SimpleNamespace(is_known=lambda _visitor: answer))
    connection.connection_made(conn)
    key = asyncssh.generate_private_key("ssh-ed25519")
    first = asyncio.create_task(connection.validate_public_key("lobby", key))
    await asyncio.sleep(0)
    assert await connection.validate_public_key("lobby", key) is False
    answer.set_result(True)
    assert await first is True
    assert await connection.validate_public_key("lobby", key) is True


def test_a_login_is_written_down_with_where_it_is_from() -> None:
    connection, conn = _connection()
    connection.connection_made(conn)
    connection._offered = "SHA256:" + "A" * 43
    with mock.patch.object(ssh_server, "logger") as logger:
        connection.auth_completed()
    logged = "SHA256:" + "A" * 32 + "..."
    assert logger.mock_calls == [mock.call.info("gateway_logged_in fingerprint=%s address=%s", logged, ADDRESS)]


def test_a_shell_that_ends_makes_room_for_one() -> None:
    connection, conn = _connection()
    connection.connection_made(conn)
    connection._fingerprint = "SHA256:x"
    shells = [connection.session_requested() for _ in range(ssh_server.MAX_SHELLS)]
    assert all(isinstance(shell, Shell) for shell in shells)
    assert connection.session_requested() is False
    cast("Shell", shells[0]).connection_lost(None)
    assert isinstance(connection.session_requested(), Shell)
    assert connection.session_requested() is False


async def test_a_shell_before_it_begins() -> None:
    shell, _ = _shell({})
    assert (shell._gone, shell.color_mode) == (False, "passthrough")


async def test_the_end_of_the_input_is_noted() -> None:
    shell, _ = _shell({})
    assert shell.eof_received() is True
    assert shell._gone is True
    assert shell._news.is_set()


@pytest.mark.parametrize(
    ("environment", "said"),
    [({}, ""), ({b"COLORTERM": b"truecolor"}, "truecolor"), ({b"COLORTERM": b"true\xffcolor"}, "true\ufffdcolor")],
)
async def test_the_terminal_and_what_its_variable_says_choose_the_colours(
    environment: dict[bytes, bytes], said: str
) -> None:
    shell, _ = _shell(environment)
    with (
        mock.patch.object(ssh_server, "visit", mock.AsyncMock(return_value=0)),
        mock.patch.object(ssh_server, "derive_colormode", return_value="256") as derive,
    ):
        shell.session_started()
        await cast("asyncio.Task[None]", shell._visit)
    derive.assert_called_once_with("xterm", {"COLORTERM": said})
    assert shell.color_mode == "256"


async def test_what_the_door_is_opened_with() -> None:
    """Every setting that asyncssh has a default of its own for is said, whatever that is today."""
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    keys = SimpleNamespace(host_key_pem=host_key.export_private_key().decode())
    server = object()
    with mock.patch.object(asyncssh, "listen", mock.AsyncMock(return_value="open")) as listen:
        assert await ssh_server.listen(cast("Any", server), cast("Any", keys), "192.0.2.1", 2222) == "open"
    assert listen.await_args is not None
    assert listen.await_args.args == ("192.0.2.1", 2222)
    settings = dict(listen.await_args.kwargs)
    make = settings.pop("server_factory")
    first, second = make(), make()
    assert isinstance(first, GatewayConnection)
    assert first is not second
    assert (first._server, first._doorway is second._doorway) == (server, True)
    [used] = settings.pop("server_host_keys")
    assert used.get_fingerprint() == host_key.get_fingerprint()
    assert settings == {
        "config": None,
        "authorized_client_keys": None,
        "x509_trusted_certs": None,
        "host_based_auth": False,
        "password_auth": False,
        "kbdint_auth": False,
        "gss_host": None,
        "agent_forwarding": False,
        "x11_forwarding": False,
        "allow_scp": False,
        "line_editor": False,
        "encoding": None,
        "signature_algs": ssh_server._SIGNATURES,
        "compression_algs": ("none",),
        "login_timeout": 30,
        "keepalive_interval": 30,
    }
