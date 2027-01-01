#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm open`` — open the local ``/app/`` dashboard with a one-time login ticket."""

from __future__ import annotations

import json
import sys
import urllib.error
import urllib.request
import webbrowser
from typing import TYPE_CHECKING, Any
from urllib.parse import urlparse

from provide.uterm.server.dev_idp import read_dev_token
from provide.uterm.server.login_tickets import is_loopback_peer

if TYPE_CHECKING:
    import argparse

DEFAULT_OPEN_URL = "http://127.0.0.1:8780"


class _LocalOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args: Any, **kwargs: Any) -> None:
        return None


def _request_login_ticket(base_url: str, token: str) -> str:
    """POST ``/auth/ticket`` on a loopback server and return the full one-time URL."""
    parsed = urlparse(base_url)
    if (
        parsed.scheme not in {"http", "https"}
        or not is_loopback_peer(parsed.hostname)
        or any(c in "@?#\\" or c.isspace() or not c.isprintable() for c in base_url)
    ):
        raise ValueError("uterm open only supports loopback server URLs")
    root = base_url.rstrip("/")
    req = urllib.request.Request(  # noqa: S310
        f"{root}/auth/ticket",
        data=b"",
        headers={"Authorization": f"Bearer {token}", "User-Agent": "uterm-open/1.0"},
        method="POST",
    )
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), _LocalOnly())
    with opener.open(req, timeout=5) as resp:
        body = resp.read(4097)
    if len(body) > 4096:
        raise ValueError("ticket response too large")
    payload = json.loads(body)
    rel_url = payload.get("url") if isinstance(payload, dict) else None
    if (
        not isinstance(rel_url, str)
        or not rel_url.startswith("/")
        or rel_url.startswith("//")
        or "\\" in rel_url
        or not rel_url.isprintable()
    ):
        raise ValueError("server response missing ticket url")
    return f"{root}{rel_url}"


def _cmd_open(args: argparse.Namespace) -> None:
    """Execute ``uterm open`` — mint a one-time ticket and open the browser."""
    token = str(args.token).strip() if args.token else (read_dev_token() or "")
    if not token:
        print(
            "error: no dev token found; start `uterm server` or pass --token",
            file=sys.stderr,
        )
        sys.exit(1)

    try:
        login_url = _request_login_ticket(str(args.url), token)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(1)
    except urllib.error.HTTPError as exc:
        exc.close()
        print(f"error: ticket request failed (HTTP {exc.code})", file=sys.stderr)
        sys.exit(1)
    except OSError:
        print(f"error: cannot reach server at {args.url}", file=sys.stderr)
        sys.exit(1)

    print(login_url)
    if not args.no_browser:
        webbrowser.open(login_url)


def add_open_subcommand(sub: Any) -> None:
    """Register the ``open`` subcommand on the ``uterm`` CLI."""
    open_p = sub.add_parser(
        "open",
        help="open the local /app/ UI in your browser using a one-time loopback ticket",
        description="Mint a one-time loopback login ticket and open /app/ in the default browser.",
    )
    open_p.add_argument(
        "--url",
        default=DEFAULT_OPEN_URL,
        help=f"loopback base URL of the running uterm server (default: {DEFAULT_OPEN_URL})",
    )
    open_p.add_argument(
        "--token",
        default=None,
        help="bearer token (defaults to reading the local dev token file)",
    )
    open_p.add_argument(
        "--no-browser",
        action="store_true",
        default=False,
        help="print the one-time login URL without launching a browser",
    )
    open_p.set_defaults(func=_cmd_open)
