#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The SSH side of the gateway: who may come in, and the terminal they bring.

A public key is the only way in, and the server says whether it is one. What a
visitor then sees is in :mod:`provide.uterm.gateway.ssh_visit`.
"""

from __future__ import annotations

import asyncio
from collections import Counter
from ipaddress import IPv6Address, ip_address
from typing import TYPE_CHECKING, Any, cast

import asyncssh

from provide.telemetry import get_logger
from provide.uterm.gateway._iac_negotiate import derive_colormode
from provide.uterm.gateway.server_client import NoAnswerError, Visitor
from provide.uterm.gateway.ssh_visit import visit, why_unanswered
from provide.uterm.server.audit import legible_fingerprints
from provide.uterm.server.ssh_key_text import SshKeyTextError, parse_public_key

if TYPE_CHECKING:
    from provide.uterm.colors import ColorMode
    from provide.uterm.gateway.key_files import GatewayKeys
    from provide.uterm.gateway.server_client import ServerClient

logger = get_logger(__name__)

MAX_KEYS_TRIED = 6
LOGIN_TIMEOUT_S = 30
MAX_WAITING_PER_ADDRESS = 10
MAX_CONNECTIONS = 1_000
MAX_SHELLS = 10
KEEPALIVE_S = 30

#: The most columns and rows that a terminal is taken to have. Its client may say
#: any number of 32 bits, and what it is shown can be as long as it is high.
MAX_COLUMNS = 1_000
MAX_ROWS = 1_000

#: What a connection may send of its environment, in all its shells together: so many
#: variables, and so many bytes of names and values. A client may send them at any time.
MAX_ENVIRONMENT_VARIABLES = 32
MAX_ENVIRONMENT_BYTES = 1024

#: How much typing is kept for a server that does not take it yet.
_MAX_TYPED_BYTES = 64 * 1024

#: Never ``ssh-rsa``, which is RSA with SHA-1. asyncssh takes any signature that
#: the kind of key can make, whatever it has told the client.
_SIGNATURES = (
    "ssh-ed25519",
    "sk-ssh-ed25519@openssh.com",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "rsa-sha2-512",
    "rsa-sha2-256",
)


class Doorway:
    """Counts who is at the gateway."""

    def __init__(self) -> None:
        self._waiting: Counter[str] = Counter()
        self._connections = 0

    @staticmethod
    def _place(address: str) -> str:
        """One place has one IPv4 address, but a whole /64 of IPv6."""
        ip = ip_address(address)
        return str(ip) if ip.version == 4 else str(int(ip) >> 64)

    def come(self, address: str) -> bool:
        place = self._place(address)
        if self._connections >= MAX_CONNECTIONS or self._waiting[place] >= MAX_WAITING_PER_ADDRESS:
            return False
        self._connections += 1
        self._waiting[place] += 1
        return True

    def logged_in(self, address: str) -> None:
        place = self._place(address)
        self._waiting[place] -= 1
        if not self._waiting[place]:
            del self._waiting[place]

    def leave(self, address: str, *, waiting: bool) -> None:
        self._connections -= 1
        if waiting:
            self.logged_in(address)


def peer_address(peername: Any) -> str:
    """The address of a peer in the one form a pass takes: no zone, no mapped IPv4."""
    ip = ip_address(str(peername[0]).partition("%")[0])
    mapped = ip.ipv4_mapped if isinstance(ip, IPv6Address) else None
    return str(mapped or ip)


class Allowance:
    """What is left to a connection of its environment."""

    def __init__(self) -> None:
        self._variables = self._bytes = 0

    def take(self, name: bytes, value: bytes) -> bool:
        """Whether one more variable is taken; also one that was sent before counts."""
        self._variables += 1
        self._bytes += len(name) + len(value)
        return self._variables <= MAX_ENVIRONMENT_VARIABLES and self._bytes <= MAX_ENVIRONMENT_BYTES


class _Environment(dict[bytes, bytes]):
    """The variables of one shell. asyncssh keeps in it whatever a client sends."""

    def __init__(self, allowance: Allowance) -> None:
        super().__init__()
        self._allowance = allowance

    def __setitem__(self, name: bytes, value: bytes) -> None:
        if not self._allowance.take(name, value):
            logger.warning("gateway_too_much_environment")
            # Ends the connection.
            raise asyncssh.ProtocolError("Too much environment")
        super().__setitem__(name, value)


class GatewayConnection(asyncssh.SSHServer):
    """One SSH connection."""

    def __init__(self, server: ServerClient, doorway: Doorway) -> None:
        self._server, self._doorway = server, doorway
        self._address = ""
        self._known: dict[str, bool] = {}
        self._offered = ""
        # The key whose signature was good. A key that is only offered says
        # nothing about who is there: anybody can offer any public key.
        self._fingerprint: str | None = None
        self._shells = 0
        self._allowance = Allowance()

    # --- the connection ---

    def connection_made(self, conn: asyncssh.SSHServerConnection) -> None:
        self._conn = conn
        address = peer_address(conn.get_extra_info("peername"))
        if self._doorway.come(address):
            self._address = address
        else:
            logger.warning("gateway_too_many_connections address=%s", address)
            conn.abort()

    def connection_lost(self, exc: Exception | None) -> None:
        if self._address:
            self._doorway.leave(self._address, waiting=self._fingerprint is None)

    # --- logging in ---

    def begin_auth(self, username: str) -> bool:
        return True

    def public_key_auth_supported(self) -> bool:
        return True

    async def validate_public_key(self, username: str, key: asyncssh.SSHKey) -> bool:
        """Whether *key* may log in; asked when it is offered and when it has signed."""
        fingerprint = key.get_fingerprint()
        if fingerprint not in self._known:
            if len(self._known) >= MAX_KEYS_TRIED:
                self._conn.disconnect(asyncssh.DISC_NO_MORE_AUTH_METHODS_AVAILABLE, "Too many authentication failures")
                return False
            # Before anything is awaited, so that keys offered at once count too.
            self._known[fingerprint] = False
            self._known[fingerprint] = await self._is_known(fingerprint, key)
        key.all_sig_algorithms = {name.encode() for name in _SIGNATURES} & set(key.all_sig_algorithms)
        self._offered = fingerprint
        return self._known[fingerprint]

    async def _is_known(self, fingerprint: str, key: asyncssh.SSHKey) -> bool:
        try:
            parse_public_key(key.export_public_key("openssh").decode())
        except SshKeyTextError as exc:
            self._conn.send_auth_banner(f"The key {fingerprint} cannot be used here: {exc}\r\n")
            return False
        try:
            known = await self._server.is_known(Visitor(fingerprint, self._address))
        except NoAnswerError as exc:
            self._conn.send_auth_banner(f"{why_unanswered(exc)}\r\n")
            return False
        if not known:
            self._conn.send_auth_banner(
                f"The key {fingerprint} is not known here, or its holder has not signed in for a while.\r\n"
                f"Sign in and look at {self._server.keys_page}\r\n"
            )
        return known

    def auth_completed(self) -> None:
        self._fingerprint = self._offered
        self._doorway.logged_in(self._address)
        logged = legible_fingerprints(self._fingerprint)
        logger.info("gateway_logged_in fingerprint=%s address=%s", logged, self._address)

    # --- the terminal ---

    def session_requested(self) -> asyncssh.SSHServerSession[bytes] | bool:
        if self._fingerprint is None or self._shells >= MAX_SHELLS:
            return False
        self._shells += 1
        visitor = Visitor(self._fingerprint, self._address)
        wanted = self._conn.get_extra_info("username")
        return Shell(self._server, visitor, wanted, self._shell_ended, self._allowance)

    def _shell_ended(self) -> None:
        self._shells -= 1


class Shell(asyncssh.SSHServerSession[bytes]):
    """The terminal of a visitor: a shell, and nothing but a shell."""

    def __init__(self, server: ServerClient, visitor: Visitor, wanted: str, ended: Any, allowance: Allowance) -> None:
        self._server, self._visitor, self._wanted, self._ended = server, visitor, wanted, ended
        self._allowance = allowance
        self._typed = bytearray()
        self._gone = False
        self._news = asyncio.Event()
        self._writable = asyncio.Event()
        self._writable.set()
        self._visit: asyncio.Task[None] | None = None
        self.color_mode: ColorMode = "passthrough"

    # --- what the channel says ---

    def connection_made(self, chan: asyncssh.SSHServerChannel[bytes]) -> None:
        self._chan = chan
        # asyncssh asks nobody whether it may keep one more.
        chan._env = _Environment(self._allowance)

    def pty_requested(self, term_type: str, term_size: Any, term_modes: Any) -> bool:
        return True

    def shell_requested(self) -> bool:
        return True

    def session_started(self) -> None:
        color_term = self._chan.get_environment_bytes().get(b"COLORTERM", b"").decode("ascii", "replace")
        mode = cast("ColorMode | None", derive_colormode(self._chan.get_terminal_type(), {"COLORTERM": color_term}))
        self.color_mode = mode or "passthrough"
        self._visit = asyncio.create_task(self._run())

    def data_received(self, data: bytes, datatype: Any) -> None:
        self._typed += data
        self._news.set()
        if len(self._typed) >= _MAX_TYPED_BYTES:
            self._chan.pause_reading()

    def eof_received(self) -> bool:
        self._gone = True
        self._news.set()
        # What the server still sends is still shown.
        return True

    def pause_writing(self) -> None:
        self._writable.clear()

    def resume_writing(self) -> None:
        self._writable.set()

    def connection_lost(self, exc: Exception | None) -> None:
        self._ended()
        if self._visit is not None:
            self._visit.cancel()

    # --- what the visit asks ---

    @property
    def size(self) -> tuple[int, int]:
        """The columns and rows of the window as it is now."""
        columns, rows, *_pixels = self._chan.get_terminal_size()
        return min(columns, MAX_COLUMNS), min(rows, MAX_ROWS)

    @property
    def rows(self) -> int:
        return self.size[1]

    async def read(self) -> bytes:
        while not self._typed and not self._gone:
            self._news.clear()
            await self._news.wait()
        typed = bytes(self._typed)
        self._typed.clear()
        self._chan.resume_reading()
        return typed

    async def write(self, data: bytes) -> None:
        await self._writable.wait()
        self._chan.write(data)

    async def _run(self) -> None:
        status = 1
        try:
            status = await visit(self, self._server, self._visitor, self._wanted)
        finally:
            self._chan.exit(status)


async def listen(server: ServerClient, keys: GatewayKeys, bind: str, port: int) -> asyncssh.SSHAcceptor:
    """Open the gateway's door at *bind* and *port*."""
    doorway = Doorway()
    return await asyncssh.listen(
        bind,
        port,
        server_factory=lambda: GatewayConnection(server, doorway),
        server_host_keys=[asyncssh.import_private_key(keys.host_key_pem)],
        # No file of the account that runs the gateway has a say.
        config=None,
        authorized_client_keys=None,
        x509_trusted_certs=None,
        host_based_auth=False,
        password_auth=False,
        kbdint_auth=False,
        gss_host=None,
        agent_forwarding=False,
        x11_forwarding=False,
        allow_scp=False,
        line_editor=False,
        encoding=None,
        signature_algs=_SIGNATURES,
        # One packet of a compressed stream can be a thousand times as long as it came.
        compression_algs=("none",),
        login_timeout=LOGIN_TIMEOUT_S,
        keepalive_interval=KEEPALIVE_S,
    )
