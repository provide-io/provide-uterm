#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Telnet-backed connector for the hosted server app."""

from __future__ import annotations

import contextlib
import hashlib
import time
from typing import Any

from provide.telemetry import get_logger
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.screen import decode_cp437
from provide.uterm.server.connectors.base import SessionConnector
from provide.uterm.transports.telnet import TelnetTransport

logger = get_logger(__name__)

_COLS = 80
_ROWS = 25


class TelnetSessionConnector(SessionConnector):
    """Connect a hosted session to a remote telnet endpoint."""

    _VALID_CONFIG_KEYS: frozenset[str] = frozenset(
        {"host", "port", "input_mode", "hub_overlay", "block_private_connector_targets"}
    )

    def __init__(self, session_id: str, display_name: str, config: dict[str, Any]) -> None:
        unknown = set(config) - self._VALID_CONFIG_KEYS
        if unknown:
            raise ValueError(f"unknown telnet connector_config keys: {sorted(unknown)}")
        self._session_id = session_id
        self._display_name = display_name
        self._host = str(config.get("host", TerminalDefaults.TELNET_HOST))
        self._port = int(config.get("port", TerminalDefaults.TELNET_REMOTE_PORT))
        self._transport = TelnetTransport()
        self._connected = False
        self._input_mode = str(config.get("input_mode", "open"))
        self._hub_overlay: bool = bool(config.get("hub_overlay", True))
        self._block_private = bool(config.get("block_private_connector_targets", False))
        self._paused = False
        self._received_bytes = 0
        self._screen_buffer = ""
        self._banner = f"Connected to telnet://{self._host}:{self._port}"

    def _screen(self) -> str:
        if not self._hub_overlay:
            return self._screen_buffer
        header = [
            f"\x1b[1;35m[{self._display_name} ({self._session_id})]\x1b[0m",
            "-" * 60,
            f"\x1b[32mUpstream:\x1b[0m telnet://{self._host}:{self._port}",
            f"\x1b[32mMode:\x1b[0m {'Shared input' if self._input_mode == 'open' else 'Exclusive hijack'}",
            f"\x1b[32mControl:\x1b[0m {'Paused for hijack' if self._paused else 'Live'}",
            f"\x1b[33m{self._banner}\x1b[0m",
            "",
        ]
        lines = (header + self._screen_buffer.splitlines())[-_ROWS:]
        return "\n".join(lines)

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
            "prompt_detected": {"prompt_id": "telnet_stream"},
            "ts": time.time(),
        }

    def _hello(self) -> dict[str, Any]:
        from provide.uterm.shell.terminal._output import worker_hello as _worker_hello

        return _worker_hello(self._input_mode)

    async def _assert_peer_allowed(self) -> None:
        """Run the actual connected peer IP through the egress metadata check.

        Disconnects the transport and raises ``EgressBlockedError`` if the peer
        is a blocked target. A missing peer IP (None) is treated as "proceed" —
        the create-time guard already validated the resolved name, and this
        check only ever ABORTS on a positively-identified blocked peer.
        """
        from provide.uterm.server.egress import assert_ip_allowed

        peer_ip = self._transport.peer_ip()
        if not peer_ip:
            return
        try:
            assert_ip_allowed(peer_ip, block_private=self._block_private)
        except Exception:
            with contextlib.suppress(Exception):
                await self._transport.disconnect()
            logger.warning(
                "telnet_connector_peer_blocked session_id=%s host=%s peer_ip=%s — aborting (DNS-rebind guard)",
                self._session_id,
                self._host,
                peer_ip,
            )
            raise

    async def start(self) -> None:
        await self._transport.connect(self._host, self._port)
        # M3 (DNS-rebinding) post-connect mitigation: validate the REAL peer IP
        # we reached before marking the connector live.  Aborts on a blocked
        # peer. Metadata IPs are always blocked; private/internal peers are
        # blocked when the server config enables that policy.
        await self._assert_peer_allowed()
        self._connected = True

    async def stop(self) -> None:
        await self._transport.disconnect()
        self._connected = False

    def is_connected(self) -> bool:
        # Not the transport's word: one whose peer has gone may still hold what
        # the peer said last. The session ends when a read says so.
        return self._connected

    async def poll_messages(self) -> list[dict[str, Any]]:
        if not self.is_connected():
            return []
        try:
            data = await self._transport.receive(4096, 100)
        except ConnectionError as exc:
            logger.warning("telnet_connector receive failed: %s", exc)
            with contextlib.suppress(Exception):
                await self._transport.disconnect()
            self._connected = False
            return []
        if not data:
            return []
        self._received_bytes += len(data)
        text = decode_cp437(data)
        self._screen_buffer = (self._screen_buffer + text)[-32_000:]
        self._banner = f"Received {self._received_bytes} bytes from telnet upstream."
        return [{"type": "term", "data": text, "ts": time.time()}, self._snapshot()]

    async def handle_input(self, data: str) -> list[dict[str, Any]]:
        if self.is_connected():
            try:
                await self._transport.send(data.encode("cp437", errors="replace"))
            except ConnectionError as exc:
                logger.warning("telnet_connector send failed: %s", exc)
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
                f"[telnet session analysis — worker: {self._session_id}]",
                f"host: {self._host}",
                f"port: {self._port}",
                f"input_mode: {self._input_mode}",
                f"paused: {self._paused}",
                f"bytes_received: {self._received_bytes}",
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

register_connector("telnet", TelnetSessionConnector)
