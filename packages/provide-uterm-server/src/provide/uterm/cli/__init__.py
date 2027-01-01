#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""uTerm CLI for hosting, sharing and inspecting sessions.

Install with ``pip install 'provide-uterm-server[cli]'``.
"""

from __future__ import annotations

import argparse
import asyncio
import importlib.metadata
import os
import re
import sys
from pathlib import Path
from typing import TYPE_CHECKING, Any, cast

from provide.uterm.server.connector_secrets import display_url

if TYPE_CHECKING:
    from collections.abc import Callable

    from _typeshed import SupportsWrite

    from provide.uterm.gateway import TelnetWsGateway
    from provide.uterm.transports.base import ConnectionTransport

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.models import UiConfig

_FRONTEND_DIR = Path(__file__).resolve().parent.parent / "server" / "frontend"

# ---------------------------------------------------------------------------
# Subcommand: proxy  (WS server -> outbound telnet)
# ---------------------------------------------------------------------------


def _cmd_proxy(args: argparse.Namespace) -> None:
    """Start the WsTerminalProxy server."""
    if args.transport == "ssh":
        print("error: SSH proxy is unavailable without authentication and host key verification", file=sys.stderr)
        sys.exit(1)

    try:
        import uvicorn
        from fastapi import FastAPI

        from provide.uterm.fastapi_utils import WsTerminalProxy
    except ImportError as exc:
        print(
            f"error: missing dependency — {exc}\ninstall the cli extra: pip install 'provide-uterm-server[cli]'",
            file=sys.stderr,
        )
        sys.exit(1)

    from provide.uterm.transports.telnet import TelnetTransport

    transport_factory = cast("Callable[[], ConnectionTransport]", TelnetTransport)

    proxy = WsTerminalProxy(
        args.host,
        args.bbs_port,
        transport_factory=transport_factory,
    )

    from fastapi.responses import HTMLResponse
    from starlette.staticfiles import StaticFiles

    from provide.uterm.server.ui import terminal_page_html

    app = FastAPI(title="uterm proxy", docs_url=None, redoc_url=None)
    app.include_router(proxy.create_router(args.path))

    page = terminal_page_html(f"uterm — {args.host}:{args.bbs_port}", "/static", args.path, UiConfig())
    print(f"uterm proxy  {args.transport}://{args.host}:{args.bbs_port}  ->  ws://{args.bind}:{args.port}{args.path}")
    if page is None:
        # A source checkout nobody ran the frontend build in. The socket works.
        print(f"warning: no terminal page: no frontend build in {_FRONTEND_DIR}", file=sys.stderr)
    else:

        @app.get("/", response_class=HTMLResponse)
        async def _terminal_page() -> str:
            return page

        app.mount("/static", StaticFiles(directory=str(_FRONTEND_DIR)), name="frontend")
        print(f"  terminal   http://{args.bind}:{args.port}/")

    uvicorn.run(
        app,
        host=args.bind,
        port=args.port,
        log_level="warning",
        timeout_graceful_shutdown=TerminalDefaults.SHUTDOWN_LIMIT_S,
    )


# ---------------------------------------------------------------------------
# Subcommand: listen  (TCP server -> outbound WebSocket)
# ---------------------------------------------------------------------------


def _cmd_listen(args: argparse.Namespace) -> None:
    """Start the TelnetWsGateway."""
    try:
        from provide.uterm.gateway import TelnetWsGateway
    except ImportError as exc:  # pragma: no cover
        print(
            f"error: missing dependency — {exc}\ninstall the cli extra: pip install 'provide-uterm-server[cli]'",
            file=sys.stderr,
        )
        sys.exit(1)

    if args.port == 0:
        print("error: --port must be non-zero", file=sys.stderr)
        sys.exit(1)

    gateway = TelnetWsGateway(
        args.ws_url,
        color_mode=args.color_mode,
        iac_negotiate=args.iac_negotiate,
        allow_unauthenticated=args.allow_unauthenticated_telnet,
        text_encoding=args.text_encoding,
    )
    asyncio.run(_run_listen(gateway, args.ws_url, args.bind, args.port))


async def _run_listen(gateway: TelnetWsGateway, ws_url: str, bind: str, port: int) -> None:
    server = await gateway.start(bind, port)
    print(f"uterm listen  telnet://{bind}:{port}  ->  {display_url(ws_url)}")
    try:
        await server.serve_forever()
    finally:
        server.close()


# ---------------------------------------------------------------------------
# Argument parser
# ---------------------------------------------------------------------------


class _HelpParser(argparse.ArgumentParser):
    """Apply color after wrapping so escape sequences never affect alignment."""

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        # Keep argparse's own styling out of the text we wrap and color below.
        if sys.version_info >= (3, 14):
            kwargs["color"] = False
        super().__init__(*args, **kwargs)

    def print_help(self, file: SupportsWrite[str] | None = None) -> None:
        target = sys.stdout if file is None else file
        help_text = self.format_help()
        isatty = getattr(target, "isatty", None)
        if callable(isatty) and isatty() and "NO_COLOR" not in os.environ and os.getenv("TERM") != "dumb":
            rgb = os.getenv("COLORTERM", "").lower() in {"truecolor", "24bit"}
            mint, blue = ("38;2;134;239;193", "38;2;138;202;255") if rgb else ("32", "36")
            help_text = re.sub(
                r"^(?:usage:|[^\s][^\n]*:$|uTerm\b)",
                lambda match: f"\x1b[1;{mint}m{match[0]}\x1b[0m",
                help_text,
                flags=re.MULTILINE,
            )
            help_text = re.sub(
                r"^(?:    [a-z][\w-]*\b|  -[\w-]+(?:, -[\w-]+)?|  uterm .*)",
                lambda match: f"\x1b[{blue}m{match[0]}\x1b[0m",
                help_text,
                flags=re.MULTILINE,
            )
        target.write(help_text)


def _root_parser() -> argparse.ArgumentParser:
    parser = _HelpParser(
        prog="uterm",
        allow_abbrev=False,
        description="uTerm  •  Host, share and inspect terminal sessions.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "Start on this computer:\n"
            "  uterm server --host 127.0.0.1 --port 27780\n"
            "  Check http://127.0.0.1:27780/api/health for ready.\n"
            "  The default session is a demo shell. Press Ctrl+C to stop.\n\n"
            "Share through an existing server:\n"
            "  uterm share --server https://example.com\n"
            "  Replace example.com with your server address.\n\n"
            "Inspect traffic through a tunnel:\n"
            "  uterm watch --help"
        ),
    )
    try:
        version = importlib.metadata.version("provide-uterm-server")
    except importlib.metadata.PackageNotFoundError:
        version = "unknown"
    parser.add_argument("-V", "--version", action="version", version=f"%(prog)s {version} (Python)")
    return parser


def _build_parser() -> argparse.ArgumentParser:
    parser = _root_parser()
    sub = parser.add_subparsers(dest="command", title="commands", metavar="COMMAND")
    sub.required = True

    # ---- server subcommand ----
    # The reference hosted server is also reachable via the legacy
    # ``uterm-server`` console script, but ``uterm server`` is canonical.
    from provide.uterm.server.cli import add_server_subcommand

    add_server_subcommand(sub)

    # ---- share subcommand ----
    from provide.uterm.cli.share import add_share_subcommand

    add_share_subcommand(sub)

    # ---- tunnel subcommand ----
    from provide.uterm.cli.tunnel import add_tunnel_subcommand

    add_tunnel_subcommand(sub)

    # ---- inspect subcommand ----
    from provide.uterm.cli.inspect import add_inspect_subcommand

    add_inspect_subcommand(sub)

    # ---- watch subcommand ----
    from provide.uterm.cli.watch import add_watch_subcommand

    add_watch_subcommand(sub)

    # ---- gateway and ssh-key subcommands ----
    from provide.uterm.cli.gateway import add_gateway_subcommand
    from provide.uterm.cli.ssh_key import add_ssh_key_subcommand

    add_gateway_subcommand(sub)
    add_ssh_key_subcommand(sub)

    # ---- proxy subcommand ----
    proxy_p = sub.add_parser(
        "proxy",
        help="connect a browser to a remote Telnet host",
        description=("Accept browser WebSocket connections and proxy them to a remote telnet host."),
    )
    proxy_p.add_argument("host", metavar="HOST", help="remote BBS hostname or IP")
    proxy_p.add_argument("bbs_port", metavar="PORT", type=int, help="remote BBS port")
    proxy_p.add_argument(
        "--port",
        "-p",
        metavar="PORT",
        type=int,
        default=TerminalDefaults.PROXY_PORT,
        help=f"local HTTP listen port (default: {TerminalDefaults.PROXY_PORT})",
    )
    proxy_p.add_argument(
        "--bind",
        metavar="ADDR",
        default=TerminalDefaults.BIND_ALL,  # nosec B104
        help=f"bind address (default: {TerminalDefaults.BIND_ALL})",
    )
    proxy_p.add_argument(
        "--path",
        metavar="PATH",
        default=TerminalDefaults.PROXY_WS_PATH,
        help=f"WebSocket endpoint path (default: {TerminalDefaults.PROXY_WS_PATH})",
    )
    proxy_p.add_argument(
        "--transport",
        choices=["telnet", "ssh"],
        default="telnet",
        help="outbound transport (default: telnet, SSH proxy unavailable)",
    )
    proxy_p.set_defaults(func=_cmd_proxy)

    # ---- listen subcommand ----
    listen_p = sub.add_parser(
        "listen",
        help="connect a Telnet client to a WebSocket terminal",
        description="Accept traditional telnet clients and proxy them to a remote WebSocket terminal server.",
    )
    listen_p.add_argument("ws_url", metavar="WS_URL", help="upstream WebSocket terminal URL")
    listen_p.add_argument(
        "--port",
        "-p",
        metavar="PORT",
        type=int,
        default=TerminalDefaults.GATEWAY_TELNET_PORT,
        help=f"telnet TCP listen port (default: {TerminalDefaults.GATEWAY_TELNET_PORT})",
    )
    listen_p.add_argument(
        "--bind",
        metavar="ADDR",
        default=TerminalDefaults.BIND_ALL,  # nosec B104
        help=f"bind address (default: {TerminalDefaults.BIND_ALL})",
    )
    listen_p.add_argument(
        "--color-mode",
        choices=["passthrough", "256", "16"],
        default="passthrough",
        help="ANSI color downgrade mode (default: passthrough)",
    )
    listen_p.add_argument(
        "--text-encoding",
        default="latin-1",
        help=(
            "Codec used to turn upstream WebSocket TEXT frames into bytes for "
            "the telnet client. Default latin-1 suits a BYTE-TRANSPARENT "
            "upstream, whose frames carry code points 0-255 that are really "
            "byte values. Use cp437 (or the codec your client decodes with) "
            "when the upstream sends real text: encoding characters above "
            "U+00FF as latin-1 replaces every one with '?', which silently "
            "destroys box drawing and ANSI art."
        ),
    )
    listen_p.add_argument(
        "--no-iac-negotiate",
        dest="iac_negotiate",
        action="store_false",
        default=True,
        help=(
            "Disable RFC 1091 TTYPE / RFC 1572 NEW-ENVIRON negotiation on the "
            "telnet listener. The gateway otherwise reads the client's TERM "
            "and COLORTERM, derives a colour palette, and forwards it to the "
            "upstream WS as ?colormode=... — rarely needs turning off, but "
            "useful for clients that mishandle IAC DO options."
        ),
    )
    listen_p.add_argument(
        "--allow-unauthenticated-telnet",
        action="store_true",
        default=False,
        help=(
            "Explicitly allow the plaintext telnet listener on a non-loopback bind address. "
            "Only use this behind another access-control layer."
        ),
    )
    listen_p.set_defaults(func=_cmd_listen)

    # ---- audit subcommand (verify tamper-evident WORM audit log) ----
    from provide.uterm.cli.audit import add_audit_subcommand

    add_audit_subcommand(sub)

    # ---- doctor subcommand ----
    from provide.uterm.cli.doctor import add_doctor_subcommand

    add_doctor_subcommand(sub)

    # ---- mcp-config subcommand ----
    from provide.uterm.cli.mcp_config import add_mcp_config_subcommand

    add_mcp_config_subcommand(sub)

    # ---- open subcommand ----
    from provide.uterm.cli.open_browser import add_open_subcommand

    add_open_subcommand(sub)

    from provide.uterm.cli.persistent import add_worker_commands

    add_worker_commands(sub)

    return parser


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main(argv: list[str] | None = None) -> None:
    """CLI entry point — called by the ``uterm`` script."""
    if argv is None:
        argv = sys.argv[1:]
    # A version query needs neither the connectors nor the dashboard.
    parser = _root_parser() if argv and argv[0] in {"-V", "--version"} else _build_parser()
    args = parser.parse_args(argv)
    args.func(args)
