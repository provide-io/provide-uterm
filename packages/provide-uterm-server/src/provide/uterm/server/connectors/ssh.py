#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""SSH-backed connector for the hosted server app."""

from __future__ import annotations

import asyncio
import codecs
import contextlib
import hashlib
import time
from typing import Any

from provide.telemetry import get_logger
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.screen import decode_cp437
from provide.uterm.server.connectors.base import SessionConnector

try:
    import asyncssh
except ImportError as _e:  # pragma: no cover
    raise ImportError("asyncssh is required for the SSH server connector: pip install 'provide-uterm[ssh]'") from _e

logger = get_logger(__name__)
_COLS = 80
_ROWS = 25


class SshSessionConnector(SessionConnector):
    """Connect a hosted session to a remote SSH shell."""

    _VALID_CONFIG_KEYS: frozenset[str] = frozenset(
        {
            "host",
            "encoding",
            "port",
            "username",
            "password",
            "client_keys",
            "client_key_path",
            "client_key",
            "client_key_data",
            "known_hosts",
            "insecure_no_host_check",
            "input_mode",
            "hub_overlay",
            "block_private_connector_targets",
        }
    )

    @staticmethod
    def _import_client_key(name: str, value: Any) -> Any:
        """Load one client key from the material itself, never from a file.

        asyncssh reads a plain string (or a tuple of them) as a path, and the
        path would be opened with the server's own permissions on behalf of
        whoever wrote the session config.
        """
        if isinstance(value, asyncssh.SSHKey):
            return value
        try:
            if isinstance(value, str | bytes):
                return asyncssh.import_private_key(value.encode("utf-8") if isinstance(value, str) else value)
        except asyncssh.KeyImportError:
            pass
        raise ValueError(f"ssh connector_config.{name} must be private key material")

    @staticmethod
    def _load_client_keys(config: dict[str, Any]) -> list[Any]:
        """Build the list of SSH client keys from the connector config."""
        if config.get("client_key_path") is not None:
            raise ValueError("ssh connector_config.client_key_path is not supported")
        named = config.get("client_keys")
        values = [("client_keys", value) for value in (named if isinstance(named, (list, tuple)) else [named])]
        values += [(name, config.get(name)) for name in ("client_key", "client_key_data")]
        return [SshSessionConnector._import_client_key(name, value) for name, value in values if value is not None]

    def __init__(self, session_id: str, display_name: str, config: dict[str, Any]) -> None:
        unknown = set(config) - self._VALID_CONFIG_KEYS
        if unknown:
            raise ValueError(f"unknown ssh connector_config keys: {sorted(unknown)}")
        encoding = config.get("encoding", "utf-8")
        if encoding not in ("utf-8", "cp437"):
            raise ValueError("ssh connector_config.encoding must be 'utf-8' or 'cp437'")
        self._encoding: str = encoding
        self._decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        client_keys = SshSessionConnector._load_client_keys(config)
        self._session_id = session_id
        self._display_name = display_name
        self._host = str(config.get("host", TerminalDefaults.TELNET_HOST))
        self._port = int(config.get("port", TerminalDefaults.SSH_REMOTE_PORT))
        self._username = str(config.get("username", "guest"))
        self._password = None if config.get("password") is None else str(config.get("password"))
        self._client_keys = client_keys
        self._known_hosts = None if config.get("known_hosts") is None else str(config.get("known_hosts"))
        if self._known_hosts is None:
            if config.get("insecure_no_host_check") is not True:
                raise ValueError(
                    f"ssh_connector requires known_hosts for session {session_id!r} connecting to {self._host}; "
                    "set connector_config.known_hosts to a known_hosts file path, "
                    "or set insecure_no_host_check=true to disable host key verification"
                )
            logger.warning(
                "ssh_connector_no_known_hosts session_id=%s host=%s — "
                "host key verification is disabled; set known_hosts in connector_config to enable it",
                session_id,
                self._host,
            )
        self._input_mode = str(config.get("input_mode", "open"))
        self._hub_overlay: bool = bool(config.get("hub_overlay", True))
        self._block_private = bool(config.get("block_private_connector_targets", False))
        self._paused = False
        self._connected = False
        self._bytes_received = 0
        self._banner = f"Connected to ssh://{self._username}@{self._host}:{self._port}"
        self._screen_buffer = ""
        self._conn: asyncssh.SSHClientConnection | None = None
        self._process: asyncssh.SSHClientProcess[Any] | None = None
        self._stdin: Any = None
        self._stdout: Any = None

    def _screen(self) -> str:
        if not self._hub_overlay:
            return self._screen_buffer
        header = [
            f"\x1b[1;35m[{self._display_name} ({self._session_id})]\x1b[0m",
            "-" * 60,
            f"\x1b[32mUpstream:\x1b[0m ssh://{self._username}@{self._host}:{self._port}",
            f"\x1b[32mMode:\x1b[0m {'Shared input' if self._input_mode == 'open' else 'Exclusive hijack'}",
            f"\x1b[32mControl:\x1b[0m {'Paused for hijack' if self._paused else 'Live'}",
            f"\x1b[33m{self._banner}\x1b[0m",
            "",
        ]
        return "\n".join((header + self._screen_buffer.splitlines())[-_ROWS:])

    def _snapshot(self) -> dict[str, Any]:
        screen = self._screen()
        lines = screen.splitlines() or [""]
        last = lines[-1]
        return {
            "type": "snapshot",
            "screen": screen,
            "cursor": {"x": min(len(last), _COLS - 1), "y": min(len(lines) - 1, _ROWS - 1)},
            "cols": _COLS,
            "rows": _ROWS,
            "screen_hash": hashlib.sha256(screen.encode("utf-8")).hexdigest()[:16],
            "cursor_at_end": True,
            "has_trailing_space": False,
            "prompt_detected": {"prompt_id": "ssh_stream"},
            "ts": time.time(),
        }

    def _hello(self) -> dict[str, Any]:
        from provide.uterm.shell.terminal._output import worker_hello as _worker_hello

        return _worker_hello(self._input_mode)

    async def _assert_peer_allowed(self, conn: asyncssh.SSHClientConnection) -> None:
        """Run the actual connected peer IP through the egress metadata check.

        Closes *conn* and raises ``EgressBlockedError`` if the peer is a blocked
        target.  A missing peername (None) is treated as "proceed" — the
        create-time guard already validated the resolved name, and this check
        only ever ABORTS on a positively-identified blocked peer.
        """
        from provide.uterm.server.egress import assert_ip_allowed

        peer = conn.get_extra_info("peername")
        if not peer:
            return
        peer_ip = peer[0]
        try:
            assert_ip_allowed(str(peer_ip), block_private=self._block_private)
        except Exception:
            conn.close()
            with contextlib.suppress(Exception):
                await conn.wait_closed()
            logger.warning(
                "ssh_connector_peer_blocked session_id=%s host=%s peer_ip=%s — aborting (DNS-rebind guard)",
                self._session_id,
                self._host,
                peer_ip,
            )
            raise

    async def start(self) -> None:
        conn = await asyncssh.connect(
            self._host,
            port=self._port,
            username=self._username,
            password=self._password,
            known_hosts=self._known_hosts,
            config=[],
            # This runs as the server's own user, on behalf of whoever wrote the
            # session config: only the credentials in that config may be used.
            # An empty key list would make asyncssh load ~/.ssh/id_*, so no keys
            # is None; the agent and Kerberos are asked unless told otherwise.
            client_keys=self._client_keys or None,
            agent_path=None,
            gss_host=None,
            encoding=None,
            connect_timeout=30,
        )
        # M3 (DNS-rebinding) post-connect mitigation: validate the REAL peer IP
        # we reached BEFORE opening the PTY (create_process) — i.e. before any
        # application data.  The SSH handshake (incl. host-key/known-hosts
        # verification) already completed against the original hostname, so this
        # touches no verification; it only reads the connected peer IP.  Aborts
        # on a blocked peer. Metadata IPs are always blocked; private/internal
        # peers are blocked when the server config enables that policy.
        await self._assert_peer_allowed(conn)
        process = await conn.create_process(term_type="ansi", term_size=(_COLS, _ROWS), encoding=None)
        self._conn = conn
        self._process = process
        self._stdin = process.stdin
        self._decoder.reset()
        self._stdout = process.stdout
        self._connected = True

    async def stop(self) -> None:
        conn = self._conn
        self._conn = None
        process = self._process
        self._process = None
        stdin = self._stdin
        self._stdin = None
        self._stdout = None
        self._connected = False
        if stdin is not None:
            with contextlib.suppress(Exception):
                stdin.write_eof()
        if process is not None:
            with contextlib.suppress(Exception):
                process.close()
        if conn is not None:
            conn.close()
            with contextlib.suppress(Exception):
                await conn.wait_closed()

    def is_connected(self) -> bool:
        return self._connected and self._stdout is not None and self._stdin is not None and self._conn is not None

    async def poll_messages(self) -> list[dict[str, Any]]:
        stdout = self._stdout
        if not self.is_connected() or stdout is None:
            return []
        try:
            data = await asyncio.wait_for(stdout.read(4096), timeout=0.1)
        except TimeoutError:
            return []
        except Exception as exc:
            logger.warning("ssh_connector receive failed: %s", exc)
            data = b""
        if not data:
            self._connected = False
        payload = data.encode(self._encoding, errors="replace") if isinstance(data, str) else data
        self._bytes_received += len(payload)
        text = decode_cp437(payload) if self._encoding == "cp437" else self._decoder.decode(payload, final=not data)
        if not text:
            return []
        self._screen_buffer = (self._screen_buffer + text)[-32_000:]
        self._banner = f"Received {self._bytes_received} bytes from SSH upstream."
        return [{"type": "term", "data": text, "ts": time.time()}, self._snapshot()]

    async def handle_input(self, data: str) -> list[dict[str, Any]]:
        stdin = self._stdin
        if self.is_connected() and stdin is not None:
            try:
                stdin.write(data.encode(self._encoding, errors="replace"))
                await stdin.drain()
            except Exception as exc:
                logger.warning("ssh_connector send failed: %s", exc)
                said = await self.last_output()
                self._connected = False
                return [*said, self._snapshot()]
            self._banner = f"Sent {len(data)} characters upstream."
        return [self._snapshot()]

    async def handle_control(self, action: str) -> list[dict[str, Any]]:
        if action == "pause":
            self._paused = True
            self._banner = "Exclusive control active."
        elif action == "resume":
            self._paused = False
            self._banner = "Exclusive control released."
        elif action == "step":
            self._banner = "Step requested. Awaiting upstream output."
        else:
            self._banner = f"Ignored control action: {action}"
        return [self._snapshot()]

    async def get_snapshot(self) -> dict[str, Any]:
        return self._snapshot()

    async def get_analysis(self) -> str:
        return "\n".join(
            [
                f"[ssh session analysis — worker: {self._session_id}]",
                f"host: {self._host}",
                f"port: {self._port}",
                f"user: {self._username}",
                f"input_mode: {self._input_mode}",
                f"paused: {self._paused}",
                f"bytes_received: {self._bytes_received}",
                f"connected: {self.is_connected()}",
            ]
        )

    async def clear(self) -> list[dict[str, Any]]:
        self._screen_buffer = ""
        self._banner = "Screen buffer cleared."
        return [self._snapshot()]

    async def set_mode(self, mode: str) -> list[dict[str, Any]]:
        if mode not in {"open", "hijack"}:
            raise ValueError(f"invalid mode: {mode}")
        self._input_mode = mode
        if mode == "open":
            self._paused = False
        self._banner = f"Input mode set to {'Shared input' if mode == 'open' else 'Exclusive hijack'}."
        return [self._hello(), self._snapshot()]


from provide.uterm.server.connectors.registry import register_connector  # noqa: E402

register_connector("ssh", SshSessionConnector)
