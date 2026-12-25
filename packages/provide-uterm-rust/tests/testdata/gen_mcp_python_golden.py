#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the wire-level golden corpus for the Rust MCP server.

The corpora beside the TypeScript port record what a tool asks the *client*.
This one records both ends of the reference ``uterm-mcp`` as a peer sees them:
the published tool list, the HTTP request a call turns into, and the MCP result
it comes back as. The calls are the ones those corpora already make, plus the
argument spellings a model gets wrong.

# uv-package: provide-uterm-client

Usage (from the repository root)::

    uv run --package provide-uterm-client python \\
        packages/provide-uterm-rust/tests/testdata/gen_mcp_python_golden.py
"""

from __future__ import annotations

import asyncio
import importlib.util
import ipaddress
import json
import sys
from pathlib import Path
from typing import Any
from urllib.parse import parse_qsl

import httpx2
from provide.uterm.ai import create_mcp_app
from provide.uterm.ai.server_validators import _is_internal_host, _validate_session_create_config
from pydantic import ValidationError

HERE = Path(__file__).resolve().parent
OUT = HERE / "mcp_python_golden.json"
CORPORA = HERE.parents[2] / "provide-uterm-ts" / "testdata"

_IDS = {"worker_id": "w-1", "hijack_id": "h-1"}
_CLICK = {**_IDS, "x": 1, "y": 2}

# (name, tool, arguments)
ARGUMENTS: list[tuple[str, str, dict[str, Any]]] = [
    ("nothing where something is required", "hijack_begin", {}),
    ("two things missing", "hijack_step", {}),
    ("an id that is a number", "hijack_begin", {"worker_id": 5}),
    ("an id that is null", "hijack_begin", {"worker_id": None}),
    ("an id that is a list", "session_status", {"session_id": ["s-1"]}),
    ("an argument nobody declared", "hijack_begin", {"worker_id": "w-1", "surprise": True}),
    ("a number as text", "hijack_begin", {"worker_id": "w-1", "lease_s": "45"}),
    ("a number as padded text", "hijack_begin", {"worker_id": "w-1", "lease_s": " 45 "}),
    ("a number as signed text", "hijack_begin", {"worker_id": "w-1", "lease_s": "+45"}),
    ("a number as grouped text", "hijack_begin", {"worker_id": "w-1", "lease_s": "1_000"}),
    ("a number as badly grouped text", "hijack_begin", {"worker_id": "w-1", "lease_s": "1__0"}),
    ("a number as whole decimal text", "hijack_begin", {"worker_id": "w-1", "lease_s": "45.0"}),
    ("a number as fractional text", "hijack_begin", {"worker_id": "w-1", "lease_s": "45.5"}),
    ("a number as exponent text", "hijack_begin", {"worker_id": "w-1", "lease_s": "1e2"}),
    ("a number as empty text", "hijack_begin", {"worker_id": "w-1", "lease_s": ""}),
    ("a number as words", "hijack_begin", {"worker_id": "w-1", "lease_s": "soon"}),
    ("a whole float", "hijack_begin", {"worker_id": "w-1", "lease_s": 45.0}),
    ("a fractional float", "hijack_begin", {"worker_id": "w-1", "lease_s": 45.5}),
    ("a number as true", "hijack_begin", {"worker_id": "w-1", "lease_s": True}),
    ("a number as null", "hijack_begin", {"worker_id": "w-1", "lease_s": None}),
    ("a number as an object", "hijack_begin", {"worker_id": "w-1", "lease_s": {}}),
    ("coordinates as text", "gui_click", {**_IDS, "x": "3", "y": "-4"}),
    ("coordinates that are fractional", "gui_click", {**_IDS, "x": 3.5, "y": 4}),
    ("coordinates below zero", "gui_click", {**_IDS, "x": -3, "y": -4}),
    ("a button that is a number", "gui_click", {**_CLICK, "button": 1}),
    ("coordinates left out", "gui_drag", dict(_IDS)),
    ("a tail as null", "session_read", {"session_id": "s-1", "tail_lines": None}),
    ("a tail as the word null", "session_read", {"session_id": "s-1", "tail_lines": "null"}),
    ("a tail as text", "session_read", {"session_id": "s-1", "tail_lines": "1"}),
    ("a tail as words", "session_read", {"session_id": "s-1", "tail_lines": "few"}),
    ("a tail past any machine integer", "session_read", {"session_id": "s-1", "tail_lines": 10**30}),
    ("a time as text", "session_watch", {"session_id": "s-1", "timeout_s": "2.5"}),
    ("a time as a whole number", "session_watch", {"session_id": "s-1", "timeout_s": 3}),
    ("a time as true", "session_watch", {"session_id": "s-1", "timeout_s": True}),
    ("a time without end", "session_watch", {"session_id": "s-1", "timeout_s": "inf"}),
    ("a time as words", "session_watch", {"session_id": "s-1", "timeout_s": "soon"}),
    ("a time as null", "session_watch", {"session_id": "s-1", "timeout_s": None}),
    ("more events than any machine integer", "session_watch", {"session_id": "s-1", "max_events": 10**30}),
    ("fewer events than any machine integer", "session_watch", {"session_id": "s-1", "max_events": -(10**30)}),
    ("a group as text", "fanout_group_create", {"session_ids": "s-1"}),
    ("a group as a list in text", "fanout_group_create", {"session_ids": '["s-1", "s-2"]'}),
    ("a group as an object", "fanout_group_create", {"session_ids": {"0": "s-1"}}),
    ("a group as null", "fanout_group_create", {"session_ids": None}),
    ("a group holding a number", "fanout_group_create", {"session_ids": ["s-1", 2, None]}),
    ("a port as text", "session_create", {"connector_type": "ssh", "host": "example.test", "port": "22"}),
    ("a port past the end", "session_create", {"connector_type": "ssh", "host": "example.test", "port": 70000}),
    ("a password that is a number", "session_create", {"connector_type": "ssh", "password": 1234}),
    ("several things wrong at once", "hijack_read", {"worker_id": 1, "mode": 2, "limit": "x", "tail_lines": 0.5}),
    ("a tool nobody registered", "session_delete", {}),
]

# How the reference reads the host out of a URL.
URLS = [
    "ws://user:pw@127.0.0.1:8080/s",  # pragma: allowlist secret
    "ws://[::1]:8080/s",
    "ws://[::ffff:127.0.0.1]/",
    "ws://EXAMPLE.com:80/x",
    "ws://LOCALHOST/x",
    "ws://localhost.:1/x",
    "ws:///s",
    "ws://",
    "ws://@localhost/",
    "ws://a@b@localhost/",
    "ws://localhost?x",
    "ws://localhost#x",
    "ws://example.com/@localhost",
    "ws://example.com?@localhost",
    "ws://example.com:80:80/",
    "ws://0x7f.1/",
    "ssh://10.0.0.1:22",
    "telnet://169.254.169.254:80/latest",
    "https://feed.example/s?next=http://localhost/",
    "ws://lo\tcalhost/",
]


class _Recorder:
    """A server that records what it was asked and answers to script."""

    def __init__(self, ok: bool, data: Any) -> None:
        self.ok = ok
        self.data = data
        self.requests: list[dict[str, Any]] = []

    def __call__(self, request: httpx2.Request) -> httpx2.Response:
        content = request.read()
        self.requests.append(
            {
                "method": request.method,
                "path": request.url.path,
                "query": [list(pair) for pair in parse_qsl(request.url.query.decode(), keep_blank_values=True)],
                "body": json.loads(content) if content else None,
            }
        )
        # Not ``json=``: that sends an empty body for ``None``.
        held = isinstance(self.data, dict) and self.data.get("ok") is False
        return httpx2.Response(200 if self.ok else 202 if held else 503, text=json.dumps(self.data))


def _call(tool: str, args: dict[str, Any], ok: bool, data: Any) -> dict[str, Any]:
    recorder = _Recorder(ok, data)
    app = create_mcp_app("http://server.test", default_role="admin", transport=httpx2.MockTransport(recorder))
    record: dict[str, Any] = {}
    try:
        result = asyncio.run(app.call_tool(tool, args))
        record["result"] = result.model_dump(mode="json", by_alias=True, exclude_none=True)
    except Exception as exc:
        # What the server turns into an ``isError`` result.
        record["error"] = str(exc).split("\n", 1)[0]
        if isinstance(exc.__cause__, ValidationError):
            record["issues"] = [
                {"loc": ".".join(map(str, e["loc"])), "type": e["type"], "msg": e["msg"]}
                for e in exc.__cause__.errors()
            ]
    return {**record, "requests": recorder.requests}


def _shared_cases() -> list[tuple[Any, ...]]:
    cases: list[tuple[Any, ...]] = []
    for stem in ("gen_mcphijacktools_golden", "gen_mcpsessiontools_golden"):
        spec = importlib.util.spec_from_file_location(stem, CORPORA / f"{stem}.py")
        assert spec is not None
        assert spec.loader is not None
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        cases.extend(module.CASES)
    return cases


def _hosts() -> list[str]:
    """Both sides of every boundary the address classification draws."""
    hosts: list[str] = []
    for constants in (ipaddress._IPv4Constants, ipaddress._IPv6Constants):  # type: ignore[attr-defined]
        networks: list[Any] = []
        for value in vars(constants).values():
            networks.extend(value if isinstance(value, list) else [value])
        for network in networks:
            if not isinstance(network, (ipaddress.IPv4Network, ipaddress.IPv6Network)):
                continue
            for number in (
                int(network.network_address) - 1,
                int(network.network_address),
                int(network.broadcast_address),
                int(network.broadcast_address) + 1,
            ):
                if 0 <= number < 2**network.max_prefixlen:
                    hosts.append(str(type(network.network_address)(number)))
    mapped = [f"::ffff:{host}" for host in hosts if ":" not in host]
    extra = [
        "::ffff:8.8.8.8",
        "::1%lo0",
        "fe80::1%en0",
        "2606:4700::1111%en0",
        "::127.0.0.1",
        "2002:7f00:1::",
        "64:ff9b::7f00:1",
    ]
    return sorted({*hosts, *mapped, *extra})


def _url(url: str) -> dict[str, Any]:
    try:
        rejection = _validate_session_create_config(connector_type="websocket", url=url, port=None)
    except ValueError:
        return {"url": url, "crashes": True}
    return {"url": url, "rejection": rejection}


def _line(record: Any) -> str:
    """One record as JSON, its made-up passwords marked for detect-secrets."""
    line = json.dumps(record, ensure_ascii=False)
    if '"password": "' in line or "user:pw@" in line:
        line = json.dumps({**record, "note": "# pragma: allowlist secret"}, ensure_ascii=False)
    return line


def main() -> None:
    app = create_mcp_app("http://server.test")
    tools = asyncio.run(app.list_tools())
    screen = {"snapshot": {"screen": "one\ntwo", "cols": 80}}
    corpus = {
        "python": f"{sys.version_info.major}.{sys.version_info.minor}",
        "tools": [tool.model_dump(mode="json", by_alias=True, exclude_none=True) for tool in tools],
        "calls": [
            {"name": case[0], "tool": case[1], "args": case[2], "ok": case[3], "data": case[4], **_call(*case[1:5])}
            for case in _shared_cases()
        ],
        "arguments": [
            {"name": name, "tool": tool, "args": args, "ok": True, "data": screen, **_call(tool, args, True, screen)}
            for name, tool, args in ARGUMENTS
        ],
        "hosts": [{"host": host, "internal": _is_internal_host(host)} for host in _hosts()],
        "urls": [_url(url) for url in URLS],
    }
    # One record to a line: short enough to diff.
    sections = [
        f"{json.dumps(name)}: "
        + (
            "[\n" + ",\n".join(_line(record) for record in section) + "\n]"
            if isinstance(section, list)
            else json.dumps(section)
        )
        for name, section in corpus.items()
    ]
    OUT.write_text("{\n" + ",\n".join(sections) + "\n}\n", encoding="utf-8")


if __name__ == "__main__":
    main()
