#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for the ``uterm mcp-config`` CLI subcommand."""

from __future__ import annotations

import contextlib
import io
import json

import pytest

from provide.uterm.cli import _build_parser, main

pytestmark = pytest.mark.timeout(5)


def _run(argv: list[str]) -> str:
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        main(argv)
    return out.getvalue()


class TestMcpConfigCli:
    def test_parser_defaults(self) -> None:
        args = _build_parser().parse_args(["mcp-config"])
        assert args.command == "mcp-config"
        assert args.url == "http://127.0.0.1:8780"
        assert args.role == "viewer"
        assert callable(args.func)

    def test_default_json_output(self) -> None:
        raw = _run(["mcp-config"])
        data = json.loads(raw)
        assert data == {
            "mcpServers": {
                "uterm": {
                    "command": "uterm-mcp",
                    "args": ["--url", "http://127.0.0.1:8780", "--role", "viewer"],
                }
            }
        }

    def test_custom_url_and_role(self) -> None:
        raw = _run(["mcp-config", "--url", "https://uterm.example.com/", "--role", "operator"])
        data = json.loads(raw)
        assert data["mcpServers"]["uterm"]["args"] == [
            "--url",
            "https://uterm.example.com",
            "--role",
            "operator",
        ]

    def test_invalid_role_rejected(self) -> None:
        with pytest.raises(SystemExit) as exc:
            _build_parser().parse_args(["mcp-config", "--role", "superuser"])
        assert exc.value.code == 2
