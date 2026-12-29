#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Default host/port constants for provide-uterm transports."""

from __future__ import annotations

from pathlib import Path
from typing import Literal


class TerminalDefaults:
    """Default host/port values used across provide-uterm transports and gateways.

    All constants are class-level and can be referenced as ``TerminalDefaults.X``
    without instantiation.  Override at the call site rather than modifying
    this class directly.
    """

    TELNET_HOST: str = "127.0.0.1"
    TELNET_PORT: int = 2102
    SSH_PORT: int = 2222
    GATEWAY_TELNET_PORT: int = 2112
    GATEWAY_SSH_PORT: int = 2222

    BIND_ALL: str = "0.0.0.0"  # nosec B104  # bind-all for gateway/proxy
    PROXY_PORT: int = 8765  # uterm proxy default HTTP listen port
    PROXY_WS_PATH: str = "/ws/terminal"  # uterm proxy default WebSocket path
    SERVER_HOST: str = "127.0.0.1"  # provide-uterm-server default bind host
    SERVER_PORT: int = 8780  # provide-uterm-server default port
    # How long a server that shuts down waits for open connections before it ends
    # them (seconds). One to a browser that does not read would else hold it up for a
    # minute, and a stream of events for as long as somebody listens.
    SHUTDOWN_LIMIT_S: int = 10
    TELNET_REMOTE_PORT: int = 23  # default remote telnet port (connect-to)
    SSH_REMOTE_PORT: int = 22  # default remote SSH port (connect-to)
    WS_PING_INTERVAL: int = 20  # websocket ping interval (seconds)
    WS_PING_TIMEOUT: int = 20  # websocket ping response timeout (seconds)
    WS_OPEN_TIMEOUT: float = 10.0  # TCP/TLS/HTTP opening deadline (seconds)
    WS_CLOSE_TIMEOUT: int = 10  # websocket close timeout (seconds)
    # How long attaching to a console may take from looking up its host until it is
    # ready, over all addresses of the host (seconds).
    CONSOLE_HANDSHAKE_S: float = 15.0
    RECONNECT_MAX_RETRIES: int = 5  # reconnect attempts before giving up
    RECONNECT_BASE_BACKOFF_S: float = 0.5  # initial reconnect backoff (seconds)
    RECONNECT_MAX_BACKOFF_S: float = 30.0  # ceiling for reconnect backoff (seconds)
    # Window used to coalesce change-driven snapshot pushes. A burst of terminal
    # output arrives as many chunks within milliseconds, and a snapshot per chunk
    # would put a fully rendered screen on the wire for each one; this bounds how
    # long a screen change can stay unpublished without paying that cost.
    SNAPSHOT_PUSH_DEBOUNCE_S: float = 0.1
    # A hub retains at most this many characters per terminal event. Bridges
    # split larger input frames at the same boundary so ring replay is lossless.
    MAX_EVENT_DATA_CHARS: int = 8192
    # How long a session's output must pause before its recording takes the
    # screen, when recording.screen_interval_s asks for its screens. A repaint
    # arrives as many chunks; a screen taken mid-burst is half of one.
    RECORDED_SCREEN_SETTLE_S: float = 0.25

    # PAM logins and retained capture screens.
    PAM_MODE: Literal["notify"] = "notify"
    PAM_AUTO_SESSION_COMMAND: str = "/bin/bash"
    PAM_CAPTURE_OWNER: Literal["pam_user"] = "pam_user"
    PAM_CAPTURE_OWNER_HOOK_TIMEOUT_S: float = 1.0
    OWNER_ONLY_CAPTURE_SOCKET_MODE: int = 0o600
    OWNER_AND_GROUP_CAPTURE_SOCKET_MODE: int = 0o660
    PREVIOUS_KEEP_DAYS: int = 0
    PREVIOUS_SCROLLBACK_LINES: int = 1000
    MAX_PREVIOUS_KEEP_DAYS: int = 3650
    MAX_PREVIOUS_SCROLLBACK_LINES: int = 10000

    @classmethod
    def token_file(cls) -> Path:
        """Default resume-token file path (~/.uterm/session_token)."""
        return Path.home() / ".uterm" / "session_token"
