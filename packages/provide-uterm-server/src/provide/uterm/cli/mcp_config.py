#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm mcp-config`` — print a copy-pasteable ``mcpServers`` JSON snippet.

Generates configuration for Claude Desktop, Cursor, Antigravity, and other
MCP hosts pointing at ``uterm-mcp``.
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import argparse

DEFAULT_MCP_URL = "http://127.0.0.1:8780"
DEFAULT_MCP_ROLE = "viewer"
MCP_ROLES = ("viewer", "operator", "admin")


def build_mcp_config(*, url: str = DEFAULT_MCP_URL, role: str = DEFAULT_MCP_ROLE) -> dict[str, Any]:
    """Return an ``mcpServers`` JSON-serializable dict for ``uterm-mcp``."""
    return {
        "mcpServers": {
            "uterm": {
                "command": "uterm-mcp",
                "args": ["--url", url.rstrip("/"), "--role", role],
            }
        }
    }


def _cmd_mcp_config(args: argparse.Namespace) -> None:
    """Execute ``uterm mcp-config`` and print formatted JSON to stdout."""
    payload = build_mcp_config(url=str(args.url), role=str(args.role))
    print(json.dumps(payload, indent=2))


def add_mcp_config_subcommand(sub: Any) -> None:
    """Register the ``mcp-config`` subcommand on the ``uterm`` CLI."""
    mcp_p = sub.add_parser(
        "mcp-config",
        help="print copy-pasteable mcpServers JSON for Claude Desktop / Cursor / Antigravity",
        description="Print an mcpServers JSON snippet configured for uterm-mcp.",
    )
    mcp_p.add_argument(
        "--url",
        default=DEFAULT_MCP_URL,
        help=f"base URL of the provide-uterm server (default: {DEFAULT_MCP_URL})",
    )
    mcp_p.add_argument(
        "--role",
        choices=MCP_ROLES,
        default=DEFAULT_MCP_ROLE,
        help=f"default role for the MCP client (default: {DEFAULT_MCP_ROLE})",
    )
    mcp_p.set_defaults(func=_cmd_mcp_config)
