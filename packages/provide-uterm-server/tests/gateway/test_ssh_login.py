#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Logging in with an SSH key: a gateway in front of a server, both of them real."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from secrets import token_hex
from string import ascii_letters
from typing import Any, cast
from unittest import mock

import asyncssh
import pytest

from provide.uterm.gateway import ssh_server, ssh_visit
from provide.uterm.gateway.server_client import NoAnswerError, NoSshLoginError, Visitor
from provide.uterm.gateway.ssh_server import Doorway, peer_address

from .live import LOOPBACK, ROOT, live, new_key

GREETING = "Signed in as alice (operator)\r\n"
PROMPT = "user> "


async def _until(stream: Any, text: str) -> str:
    seen = ""
    async with asyncio.timeout(20):
        while text not in seen:
            piece = await stream.read(65536)
            assert piece, f"it ended after {seen!r}"
            seen += piece
    return seen


class _Client(asyncssh.SSHClient):
    """Keeps the banners, which come before a login."""

    def __init__(self) -> None:
        self.banners: list[str] = []

    def auth_banner_received(self, msg: str, lang: str) -> None:
        self.banners.append(msg)


async def _refused(at: Any, *keys: asyncssh.SSHKey, **options: Any) -> list[str]:
    """What an SSH client is told that does not get in."""
    client = _Client()
    with pytest.raises(asyncssh.PermissionDenied):
        async with at.connect(*keys, client_factory=lambda: client, **options):
            pass
    return client.banners


# --- in ---------------------------------------------------------------------------


async def test_a_known_key_opens_the_session_that_the_user_name_says(tmp_path: Path) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key) as conn, conn.create_process(term_type="xterm-256color") as shell:
            assert (await _until(shell.stdout, PROMPT)).startswith(GREETING)
            shell.stdin.write("/say hällo 😀\r")
            assert "hällo 😀" in await _until(shell.stdout, "hällo 😀")


async def test_without_a_name_the_sessions_are_shown_that_one_may_open(tmp_path: Path) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        for user in ("nobody", "bobs"):
            async with at.connect(key, user=user) as conn, conn.create_process(term_type="xterm") as shell:
                seen = await _until(shell.stdout, "leave: ")
                assert seen == (
                    f"{GREETING}The sessions you may open:\r\n   1  The alices  (alices)\r\n"
                    "   2  The lobby  (lobby)\r\nNumber, or q to leave: "
                )
                shell.stdin.write("2\r")
                assert "\x1b[1;36mThe lobby\x1b[0m" in await _until(shell.stdout, PROMPT)
        async with at.connect(key, user="") as conn, conn.create_process() as shell:
            await _until(shell.stdout, "leave: ")
            shell.stdin.write("q\r")
            await shell.wait_closed()
            assert shell.exit_status == 0


async def test_the_second_of_two_keys_gets_in(tmp_path: Path) -> None:
    stranger, known, client = new_key(), new_key(), _Client()
    async with live(tmp_path) as at:
        await at.add_key(known)
        async with at.connect(stranger, known, client_factory=lambda: client) as conn:
            result = await asyncio.wait_for(conn.create_process(), 20)
            assert GREETING in await _until(result.stdout, PROMPT)
    [banner] = client.banners
    unknown, address = banner.splitlines()
    assert unknown.startswith(f"The key {stranger.get_fingerprint()} is not known here, ")
    assert address == f"Sign in and look at {at.url}/app/ssh-keys"


@pytest.mark.parametrize(
    ("kind", "settings"),
    [
        ("ecdsa-sha2-nistp256", {}),
        ("ecdsa-sha2-nistp384", {}),
        ("ecdsa-sha2-nistp521", {}),
        ("ssh-rsa", {"key_size": 3072}),
    ],
)
async def test_every_kind_of_key_that_is_taken_gets_in(tmp_path: Path, kind: str, settings: dict[str, Any]) -> None:
    key = new_key(kind, **settings)
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key) as conn, conn.create_process() as shell:
            assert GREETING in await _until(shell.stdout, PROMPT)


async def test_a_key_that_ends_in_what_reads_as_space_gets_in(tmp_path: Path) -> None:
    """About one Ed25519 key in 43 does."""
    key = next(key for key in iter(new_key, None) if key.public_data[-1:].isspace())
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key) as conn, conn.create_process() as shell:
            assert GREETING in await _until(shell.stdout, PROMPT)


async def test_an_admin_is_no_more_than_operator_here(tmp_path: Path) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key, ROOT)
        async with at.connect(key) as conn, conn.create_process() as shell:
            assert (await _until(shell.stdout, "\n")).startswith("Signed in as root (operator)\r\n")


async def test_a_removed_key_ends_the_session_it_opened(tmp_path: Path) -> None:
    key, other = new_key(), new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        await at.add_key(other)
        async with (
            at.connect(key) as conn,
            conn.create_process() as shell,
            at.connect(other) as kept,
            kept.create_process() as still,
        ):
            await _until(shell.stdout, PROMPT)
            await _until(still.stdout, PROMPT)
            await at.remove_key(key)
            async with asyncio.timeout(2):
                said = await _until(shell.stdout, "The server has ended this connection: ")
                said += await shell.stdout.read()
                await shell.wait_closed()
            assert said.endswith("The server has ended this connection: this SSH key was removed\r\n")
            assert shell.exit_status == 1
            # The SSH connection is still there, but it opens nothing any more.
            async with conn.create_process() as again:
                assert await again.stdout.read() == f"{ssh_visit.NOT_LET_IN}\r\n"
            still.stdin.write("/say here\r")
            await _until(still.stdout, "here")


async def test_a_lost_server_is_waited_for(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_visit, "RECONNECT_DELAY_S", 0.05)
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key) as conn, conn.create_process() as shell:
            await _until(shell.stdout, PROMPT)
            for socket in list(at.app.state.uterm_hub.registry._workers["lobby"].browsers):
                await socket.close(code=1012)
            await _until(shell.stdout, ssh_visit.LOST)
            assert "\x1b[1;36mThe lobby\x1b[0m" in await _until(shell.stdout, PROMPT)


async def test_the_end_of_the_input_ends_the_visit(tmp_path: Path) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key) as conn, conn.create_process() as shell:
            await _until(shell.stdout, PROMPT)
            shell.stdin.write_eof()
            await asyncio.wait_for(shell.wait_closed(), 10)
            assert shell.exit_status == 0


class _Channel:
    """The channel of a shell: what it was told to do."""

    def __init__(self, terminal: str | None = "xterm", **environment: str) -> None:
        self.terminal, self.environment = terminal, environment
        self.size = (80, 24, 0, 0)
        self.done: list[Any] = []

    def get_terminal_type(self) -> str | None:
        return self.terminal

    def get_terminal_size(self) -> tuple[int, int, int, int]:
        return self.size

    def get_environment_bytes(self) -> dict[bytes, bytes]:
        return {name.encode(): value.encode() for name, value in self.environment.items()}

    def __getattr__(self, name: str) -> Any:
        return lambda *args: self.done.append((name, *args))


def _shell(channel: _Channel) -> tuple[ssh_server.Shell, list[str]]:
    ended: list[str] = []
    visitor = Visitor("SHA256:" + "A" * 43, "192.0.2.7")
    shell = ssh_server.Shell(cast("Any", None), visitor, "lobby", lambda: ended.append("ended"), ssh_server.Allowance())
    shell.connection_made(cast("Any", channel))
    return shell, ended


@pytest.mark.parametrize(
    ("term", "environment", "color_mode"),
    [
        ("xterm", {}, "16"),
        ("xterm-256color", {}, "256"),
        ("xterm-256color", {"COLORTERM": "truecolor"}, "passthrough"),
        ("xterm", {"COLORTERM": "tr\u00fccolor"}, "16"),
        (None, {}, "passthrough"),
    ],
)
async def test_the_terminal_says_which_colours_it_has(
    term: str | None, environment: dict[str, str], color_mode: str
) -> None:
    channel = _Channel(term, **environment)
    shell, _ended = _shell(channel)
    with mock.patch.object(ssh_server, "visit", mock.AsyncMock(return_value=7)):
        shell.session_started()
        assert shell._visit is not None
        await shell._visit
    assert shell.color_mode == color_mode
    assert channel.done == [("exit", 7)]


HUGE = 2**32 - 1


@pytest.mark.parametrize(
    ("said", "taken"),
    [
        ((80, 24), (80, 24)),
        ((0, 0), (0, 0)),
        ((1000, 1000), (1000, 1000)),
        ((1001, 24), (1000, 24)),
        ((80, 1001), (80, 1000)),
        ((HUGE, HUGE), (1000, 1000)),
    ],
)
def test_a_terminal_is_no_larger_than_one_can_be(said: tuple[int, int], taken: tuple[int, int]) -> None:
    channel = _Channel()
    shell, _ended = _shell(channel)
    # Said when the terminal is asked for, or later when its window changes.
    channel.size = (*said, HUGE, HUGE)
    assert (shell.size, shell.rows) == (taken, taken[1])


@pytest.mark.parametrize("resized", [False, True])
async def test_a_client_that_says_it_is_huge_gets_its_screen(tmp_path: Path, resized: bool) -> None:
    key = new_key()
    # No larger, or this would take all memory once it fails.
    huge = (5000, 5000)
    async with live(tmp_path) as at:
        await at.add_key(key)
        # The list waits for a choice, so that the size changes before the first screen.
        async with (
            at.connect(key, user="") as conn,
            conn.create_process(term_type="xterm-256color", term_size=(80, 24) if resized else huge) as shell,
        ):
            await _until(shell.stdout, "leave: ")
            if resized:
                shell.change_terminal_size(*huge)
            shell.stdin.write("2\r")
            shown = await _until(shell.stdout, PROMPT)
    before, _, _ = shown.partition("\x1b[!p")
    assert before == "2" + "\r\n" * (1 + 1000)


async def test_nothing_is_compressed(tmp_path: Path) -> None:
    """One packet of a compressed stream can be a thousand times as long as it came."""
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key, compression_algs=["zlib@openssh.com", "zlib", "none"]) as conn:
            assert conn.get_extra_info("recv_compression") == "none"
            assert conn.get_extra_info("send_compression") == "none"
        with pytest.raises(asyncssh.KeyExchangeFailed):
            async with at.connect(key, compression_algs=["zlib@openssh.com"]):
                pytest.fail("it came in")


@pytest.mark.parametrize(
    ("count", "size", "shells", "ended"),
    [
        (32, 0, 1, False),
        (33, 0, 1, True),
        (1, 1023, 1, False),
        (1, 1024, 1, True),
        (2, 511, 1, False),
        (16, 0, 2, False),
        (17, 0, 2, True),
    ],
)
async def test_a_connection_takes_so_much_of_an_environment(
    tmp_path: Path, count: int, size: int, shells: int, ended: bool
) -> None:
    key = new_key()
    # Distinct one-byte names survive AsyncSSH's environment mapping. The
    # second shell repeats them against the same connection allowance.
    env = dict.fromkeys(ascii_letters[:count], "x" * size)
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key, user="") as conn:
            with mock.patch.object(ssh_server, "logger") as logger:
                for index in range(shells):
                    if ended and index == shells - 1:
                        async with asyncio.timeout(10):
                            with pytest.raises((asyncssh.ChannelOpenError, asyncssh.DisconnectError)):
                                await conn.create_process(term_type="xterm", env=env)
                            await conn.wait_closed()
                        logger.warning.assert_any_call("gateway_too_much_environment")
                    else:
                        shell = await conn.create_process(term_type="xterm", env=env)
                        await _until(shell.stdout, "leave: ")


def test_repeated_names_count_toward_the_connection_allowance() -> None:
    allowance = ssh_server.Allowance()
    for _ in range(32):
        assert allowance.take(b"LANG", b"C")
    assert not allowance.take(b"LANG", b"C")


async def test_late_variables_leave_room_for_the_next_shell(tmp_path: Path) -> None:
    corpus = Path(__file__).parents[3] / "provide-uterm-ts" / "testdata" / "gatewaylogin_golden.json"
    (row,) = json.loads(corpus.read_text("utf-8"))["environment_timing"]
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key, user="") as conn, asyncio.timeout(30):
            first = await conn.create_process(term_type="xterm", env={f"V{i}": "C" for i in range(row["first"])})
            await _until(first.stdout, "leave: ")
            # AsyncSSH only exposes environment options at process creation.
            accepted = await first.channel._make_request(
                b"env", asyncssh.packet.String(row["late_name"]), asyncssh.packet.String(row["late_value"])
            )
            assert accepted is row["accepted"]
            second = await conn.create_process(term_type="xterm", env={f"V{i}": "C" for i in range(row["next"])})
            await _until(second.stdout, "leave: ")
            first.stdin.write("2\r")
            await _until(first.stdout, PROMPT)


async def test_a_log_has_no_fingerprint_or_address(tmp_path: Path) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        with mock.patch.object(ssh_server, "logger") as logger:
            async with at.connect(key):
                pass
    [call] = [call for call in logger.info.call_args_list if call.args[0].startswith("gateway_logged_in")]
    assert call.args == ("gateway_logged_in",)


async def test_a_visit_that_fails_ends_the_shell_as_failed() -> None:
    channel = _Channel()
    shell, _ended = _shell(channel)
    with mock.patch.object(ssh_server, "visit", side_effect=RuntimeError("broken")):
        shell.session_started()
        assert shell._visit is not None
        with pytest.raises(RuntimeError, match="broken"):
            await shell._visit
    assert channel.done == [("exit", 1)]


async def test_who_types_faster_than_the_server_takes_it_is_slowed_down() -> None:
    channel = _Channel()
    shell, _ended = _shell(channel)
    shell.data_received(b"a" * (64 * 1024 - 1), None)
    assert channel.done == []
    shell.data_received(b"b", None)
    assert channel.done == [("pause_reading",)]
    assert await shell.read() == b"a" * (64 * 1024 - 1) + b"b"
    assert channel.done[1:] == [("resume_reading",)]
    waiting = asyncio.create_task(shell.read())
    await asyncio.sleep(0.01)
    assert not waiting.done()
    shell.data_received(b"c", None)
    assert await waiting == b"c"
    shell.data_received(b"d", None)
    assert shell.eof_received() is True
    assert [await shell.read(), await shell.read(), await shell.read()] == [b"d", b"", b""]


async def test_a_terminal_that_does_not_keep_up_is_waited_for() -> None:
    channel = _Channel()
    shell, _ended = _shell(channel)
    await shell.write(b"one")
    shell.pause_writing()
    waiting = asyncio.create_task(shell.write(b"two"))
    await asyncio.sleep(0.01)
    assert channel.done == [("write", b"one")]
    shell.resume_writing()
    await waiting
    assert channel.done == [("write", b"one"), ("write", b"two")]


async def test_a_lost_connection_ends_the_visit() -> None:
    shell, ended = _shell(_Channel())
    shell.connection_lost(None)
    assert ended == ["ended"]
    shell, ended = _shell(_Channel())
    with mock.patch.object(ssh_server, "visit", lambda *_: asyncio.Event().wait()):
        shell.session_started()
        await asyncio.sleep(0)
        shell.connection_lost(None)
        assert shell._visit is not None
        with pytest.raises(asyncio.CancelledError):
            await shell._visit
    assert ended == ["ended"]


# --- not in ------------------------------------------------------------------------


async def test_nothing_but_a_known_key_logs_in(tmp_path: Path) -> None:
    guess = token_hex(8)
    async with live(tmp_path) as at:
        assert await _refused(at) == []
        assert await _refused(at, password=guess) == []
        for method in ("password", "keyboard-interactive", "none", "hostbased", "gssapi-with-mic"):
            await _refused(at, preferred_auth=[method], password=guess)
        [banner] = await _refused(at, new_key())
        assert "is not known here" in banner
        for bad, why in [
            (new_key("ssh-rsa", key_size=2048), "RSA"),
            (new_key("ssh-dss"), "DSA"),
            (new_key("ssh-ed448"), "taken"),
        ]:
            banners = await _refused(at, bad, signature_algs="*")
            if why == "RSA":
                # RSA-SHA2 reaches the gateway, which rejects the short key.
                [banner] = banners
            else:
                # AsyncSSH 2.26 rejects excluded algorithms before the
                # gateway callback. Check both the early refusal and the
                # gateway's own rejection and banner independently.
                assert banners == []
                gateway = ssh_server.GatewayConnection(mock.Mock(), Doorway())
                connection = mock.Mock()
                connection.get_extra_info.return_value = (LOOPBACK, 1234)
                gateway.connection_made(connection)
                assert not await gateway.validate_public_key("lobby", bad)
                connection.send_auth_banner.assert_called_once()
                [banner] = connection.send_auth_banner.call_args.args
            assert "cannot be used here: " in banner
            assert why in banner


@pytest.mark.parametrize(
    ("answer", "said"),
    [
        (NoAnswerError, "The server cannot be asked at the moment. Please try again later."),
        (NoSshLoginError, "This server has no SSH login."),
    ],
)
async def test_no_answer_is_not_a_yes_and_says_so(tmp_path: Path, answer: type[Exception], said: str) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        with mock.patch.object(at.gateway, "is_known", side_effect=answer):
            assert await _refused(at, key) == [f"{said}\r\n"]


async def test_a_certificate_opens_nothing(tmp_path: Path) -> None:
    authority, key = new_key(), new_key()
    async with live(tmp_path) as at:
        await at.add_key(authority)
        certificate = authority.generate_user_certificate(key, "alice", principals=["lobby"])
        with pytest.raises(asyncssh.PermissionDenied):
            async with at.connect(user="lobby", client_keys=[(key, certificate)]):
                pass


async def test_the_public_half_of_a_key_proves_nothing(tmp_path: Path) -> None:
    """Anybody can offer anybody's public key; only the signature says who is there."""
    known, mine = new_key(), new_key()

    class Forger:
        """Offers one key and signs with another."""

        algorithm = known.algorithm
        sig_algorithms = known.sig_algorithms

    pair = asyncssh.load_keypairs([mine])[0]
    pair.public_data = known.public_data
    async with live(tmp_path) as at:
        await at.add_key(known)
        with pytest.raises(asyncssh.PermissionDenied):
            async with at.connect(client_keys=[pair]):
                pass


async def test_a_signature_with_sha_1_is_no_signature(tmp_path: Path) -> None:
    """Only an allowed signature from the enrolled RSA key can log in."""
    key = new_key("ssh-rsa", key_size=3072)
    async with live(tmp_path) as at:
        await at.add_key(key)
        with mock.patch.object(asyncssh.connection.SSHClientConnection, "_choose_signature_alg", _sha_1):
            assert await _refused(at, key) == []
        # AsyncSSH 2.26 also checks the negotiated algorithm before
        # calling the gateway. Use the same key with the allowed signature
        # as the positive control, keeping the live policy fixed.
        assert "ssh-rsa" not in ssh_server._SIGNATURES
        async with at.connect(key, signature_algs=["rsa-sha2-512"]):
            pass


def _sha_1(_conn: Any, keypair: Any) -> bool:
    keypair.set_sig_algorithm(b"ssh-rsa")
    return True


async def test_only_a_shell_is_to_be_had(tmp_path: Path) -> None:
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key, x11_forwarding=False) as conn:
            for wish in ({"command": "id"}, {"subsystem": "sftp"}):
                with pytest.raises(asyncssh.ChannelOpenError):
                    await conn.create_process(**wish)
            with pytest.raises(asyncssh.ChannelOpenError):
                await conn.open_connection(LOOPBACK, 22)
            with pytest.raises(asyncssh.ChannelOpenError):
                await conn.open_unix_connection("/var/run/docker.sock")
            with pytest.raises(asyncssh.ChannelListenError):
                await conn.start_server(lambda *_: None, LOOPBACK, 0)
            with pytest.raises(asyncssh.ChannelListenError):
                await conn.start_unix_server(lambda *_: None, str(tmp_path / "x"))
            # And a shell still is.
            async with conn.create_process() as shell:
                await _until(shell.stdout, PROMPT)


# --- limits ------------------------------------------------------------------------


async def test_the_seventh_key_ends_the_connection(tmp_path: Path) -> None:
    known, strangers = new_key(), [new_key() for _ in range(6)]
    async with live(tmp_path) as at:
        await at.add_key(known)
        async with at.connect(*strangers[:5], known):
            pass
        client = _Client()
        with pytest.raises(asyncssh.DisconnectError, match="Too many authentication failures"):
            async with at.connect(*strangers, known, client_factory=lambda: client):
                pass
        assert len(client.banners) == 6


async def test_who_does_not_log_in_is_not_waited_for(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_server, "LOGIN_TIMEOUT_S", 0.5)
    async with live(tmp_path) as at, asyncio.timeout(10):
        reader, writer = await asyncio.open_connection(LOOPBACK, at.port)
        assert (await reader.readline()).startswith(b"SSH-2.0-")
        await reader.read()
        writer.close()


async def test_there_is_room_for_so_many(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_server, "MAX_WAITING_PER_ADDRESS", 2)
    monkeypatch.setattr(ssh_server, "MAX_CONNECTIONS", 3)
    key = new_key()
    async with live(tmp_path) as at, asyncio.timeout(20):
        await at.add_key(key)
        waiting = [await asyncio.open_connection(LOOPBACK, at.port) for _ in range(2)]
        for reader, _writer in waiting:
            assert (await reader.readline()).startswith(b"SSH-2.0-")
        reader, writer = await asyncio.open_connection(LOOPBACK, at.port)
        assert await reader.read() == b""
        writer.close()
        waiting.pop()[1].close()
        # Whoever has logged in waits no more, and so makes room for the next.
        async with Room(let_in(at, key)) as first, Room(let_in(at, key)) as second:
            reader, writer = await asyncio.open_connection(LOOPBACK, at.port)
            assert await reader.read() == b""
            writer.close()
            assert first is not second
        waiting.pop()[1].close()


async def let_in(at: Any, key: Any) -> Any:
    """Log in as soon as the server has seen that somebody before left."""
    while True:
        try:
            return await at.connect(key)
        except (OSError, asyncssh.Error):
            await asyncio.sleep(0.01)


class Room:
    """A connection that is closed by the time this is left."""

    def __init__(self, connect: Any) -> None:
        self._connect = connect

    async def __aenter__(self) -> Any:
        self._conn = await self._connect
        return self._conn

    async def __aexit__(self, *_exc: object) -> None:
        self._conn.close()
        await self._conn.wait_closed()


async def test_a_connection_has_so_many_shells(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(ssh_server, "MAX_SHELLS", 2)
    key = new_key()
    async with live(tmp_path) as at:
        await at.add_key(key)
        async with at.connect(key) as conn:
            first, second = await conn.create_process(), await conn.create_process()
            with pytest.raises(asyncssh.ChannelOpenError):
                await conn.create_process()
            await _until(second.stdout, PROMPT)
            first.close()
            await first.wait_closed()
            async with asyncio.timeout(10):
                while True:
                    try:
                        await conn.create_process()
                        break
                    except asyncssh.ChannelOpenError:
                        await asyncio.sleep(0.01)


def test_a_place_is_one_ipv4_address_or_a_64_of_ipv6() -> None:
    doorway = Doorway()
    for number in range(ssh_server.MAX_WAITING_PER_ADDRESS):
        assert doorway.come(f"2001:db8::{number:x}")
        assert doorway.come(f"192.0.2.{number}")
        assert doorway.come("198.51.100.1")
    assert not doorway.come("2001:db8:0:0:ffff::1")
    assert doorway.come("2001:db8:0:1::1")
    assert not doorway.come("198.51.100.1")
    doorway.logged_in("2001:db8::1")
    assert doorway.come("2001:db8::2")
    doorway.leave("198.51.100.1", waiting=True)
    assert doorway.come("198.51.100.1")
    assert not doorway.come("198.51.100.1")
    # Nothing is kept of who is gone.
    doorway = Doorway()
    assert doorway.come("::1")
    doorway.leave("::1", waiting=True)
    assert not doorway._waiting


def test_a_thousand_connections_are_enough() -> None:
    doorway = Doorway()
    for number in range(ssh_server.MAX_CONNECTIONS):
        address = f"10.0.{number // 256}.{number % 256}"
        assert doorway.come(address)
        doorway.logged_in(address)
    assert not doorway.come("192.0.2.1")
    doorway.leave("10.0.0.0", waiting=False)
    assert doorway.come("192.0.2.1")
    assert not doorway.come("192.0.2.2")


@pytest.mark.parametrize(
    ("peername", "address"),
    [
        (("192.0.2.7", 5), "192.0.2.7"),
        (("::ffff:192.0.2.7", 5, 0, 0), "192.0.2.7"),
        (("fe80::1%en0", 5, 0, 4), "fe80::1"),
        (("2001:DB8:0::1", 5, 0, 0), "2001:db8::1"),
    ],
)
def test_an_address_has_the_one_form_that_a_pass_takes(peername: tuple[Any, ...], address: str) -> None:
    assert peer_address(peername) == address
