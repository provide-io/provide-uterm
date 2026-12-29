#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm watch`` — watch requests and responses in a live tunnel."""

from __future__ import annotations

import re
from ipaddress import IPv4Network, IPv6Address, ip_address
from pathlib import Path
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

from provide.telemetry import get_logger

if TYPE_CHECKING:
    import argparse

from provide.uterm.cli.share import _default_token_file_hint
from provide.uterm.defaults import TerminalDefaults
from provide.uterm.transports.ws_dial import DEFAULT_WS_MESSAGE_BYTES, message_limit

log = get_logger(__name__)

_URL_TUNNEL_RE = re.compile(r"/(?:app/(?:inspect|session|operator)/|s/)([a-zA-Z0-9_-]+)")


def extract_tunnel_id(value: str) -> str:
    """Extract tunnel ID from a bare ID or URL."""
    if "://" in value:
        m = _URL_TUNNEL_RE.search(value.split("?")[0])
        if m:
            return m.group(1)
    return value


_LOOPBACK = IPv4Network("127.0.0.0/8")


def _on_this_machine(link: str) -> bool:
    """Whether *link* leads to this machine by the name or an address of its loopback."""
    host = urlsplit(link).hostname or ""
    if host == "localhost":
        return True
    try:
        address = ip_address(host)
    except ValueError:
        return False
    return address == IPv6Address("::1") or address in _LOOPBACK


def _token_for(args: argparse.Namespace) -> str | None:
    """The token for the server that is watched.

    A link may come from anybody. So the token of the default file is for a
    server that was named with ``--server``, or on this machine; another server
    that a link leads to gets a token only if one was named.
    """
    if args.server or args.token or args.token_file or _on_this_machine(args.tunnel):
        return _read_token(args)
    return None


def _read_token(args: argparse.Namespace) -> str | None:
    if getattr(args, "token", None):
        return str(args.token)
    token_path = Path(getattr(args, "token_file", "") or str(TerminalDefaults.token_file())).expanduser()
    if token_path.is_file():
        return token_path.read_text().strip()
    return None


def _cmd_watch(args: argparse.Namespace) -> None:  # pragma: no cover — TUI entry point
    """Launch the Textual TUI traffic viewer."""
    try:
        from textual.app import App  # noqa: F401
    except ImportError:
        import sys

        print("error: missing dependency — textual\npip install 'provide-uterm-server[cli]'", file=sys.stderr)
        sys.exit(1)

    tunnel_id = extract_tunnel_id(args.tunnel)
    server = getattr(args, "server", None) or ""
    layout = getattr(args, "layout", "horizontal")
    token = _token_for(args)

    if not server and "://" in args.tunnel:
        parsed = urlsplit(args.tunnel)
        server = f"{parsed.scheme}://{parsed.netloc}"

    if not server:
        import sys

        print("error: --server is required when passing a bare tunnel ID", file=sys.stderr)
        sys.exit(1)

    ws_base = server.rstrip("/").replace("http://", "ws://").replace("https://", "wss://")
    ws_url = f"{ws_base}/ws/browser/{tunnel_id}/term"
    headers = {"Authorization": f"Bearer {token}"} if token else None

    from provide.uterm.cli._watch_app import WatchApp

    app = WatchApp(
        ws_url=ws_url,
        tunnel_id=tunnel_id,
        initial_layout=layout,
        headers=headers,
        max_message_bytes=args.max_message_bytes,
    )
    app.run()


def add_watch_subcommand(subparsers: Any) -> None:
    """Register the ``watch`` subcommand."""
    watch_p = subparsers.add_parser(
        "watch",
        help="watch requests and responses in a live tunnel",
        description="Connect to an existing tunnel and watch HTTP traffic in a terminal UI.",
    )
    watch_p.add_argument("tunnel", metavar="TUNNEL", help="tunnel ID or URL")
    watch_p.add_argument("--server", "-s", metavar="URL", default=None, help="tunnel server URL")
    watch_p.add_argument(
        "--layout",
        choices=["horizontal", "vertical", "modal"],
        default="horizontal",
        help="place details below the list (horizontal), beside it (vertical), or in a dialog (modal)",
    )
    watch_p.add_argument(
        "--max-message-bytes",
        type=lambda value: message_limit(int(value)),
        default=DEFAULT_WS_MESSAGE_BYTES,
        help="maximum inbound WebSocket message in bytes (1 to 16777216, default 1048576)",
    )
    watch_p.add_argument("--token", metavar="TOKEN", default=None, help="bearer token for auth")
    watch_p.add_argument(
        "--token-file",
        metavar="FILE",
        default=None,
        help=f"path to token file (default: {_default_token_file_hint()}, "
        "but not for a link to another machine without --server)",
    )
    watch_p.set_defaults(func=_cmd_watch)
