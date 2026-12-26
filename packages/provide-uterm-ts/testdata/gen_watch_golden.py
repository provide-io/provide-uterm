#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for `uterm watch`: which tunnel, and which token.

Somebody watching a tunnel has a link in their clipboard, not an identifier —
so the command takes either. Pulling the wrong thing out of a URL means
watching somebody else's tunnel, or nothing at all, so which part of an
address is the identifier is worth pinning exactly.

A bare identifier is taken as it stands: only something that looks like an
address is searched, and only the part before any query, since a tunnel named
in a query parameter is not the tunnel the path names.

`tokens` holds which server is asked, and with which token, for what was
typed. A link may come from anybody, so the token of the default file goes
only to a server that was named with `--server`, or to this machine. In `argv`,
`{default}` is the path of the default file and `{other}` that of another; they
hold the tokens `files` says. `host` is the name in the address of the
WebSocket, with no brackets, in lower case.

`frames` holds messages to one viewer, in order, and what each of them says
about HTTP. A frame begins with its length in bytes, however many characters
that is, and a message may end in the middle of one.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_watch_golden.py
"""

from __future__ import annotations

import json
import tempfile
from pathlib import Path
from unittest.mock import patch
from urllib.parse import urlsplit

from provide.uterm.cli import _build_parser
from provide.uterm.cli._watch_app import HttpFrames, WatchApp
from provide.uterm.cli.watch import extract_tunnel_id

from provide.uterm.control_channel import encode_control_frame, encode_terminal_data
from provide.uterm.defaults import TerminalDefaults

OUT = Path(__file__).resolve().parent / "watch_golden.json"

VALUES: list[tuple[str, str]] = [
    ("a bare identifier", "t-abc123"),
    ("an identifier with underscores", "t_abc_123"),
    ("nothing at all", ""),
    ("an inspect link", "https://warp.example/app/inspect/t-abc123"),
    ("a session link", "https://warp.example/app/session/t-abc123"),
    ("an operator link", "https://warp.example/app/operator/t-abc123"),
    ("a short share link", "https://warp.example/s/t-abc123"),
    ("a link over cleartext", "http://warp.example/s/t-abc123"),
    ("a websocket link", "wss://warp.example/s/t-abc123"),
    ("a link with a query", "https://warp.example/s/t-abc123?x=1"),
    ("a link whose query names another tunnel", "https://warp.example/s/t-abc123?id=t-other"),
    ("a link with a fragment", "https://warp.example/s/t-abc123#top"),
    ("a link with something after the identifier", "https://warp.example/s/t-abc123/more"),
    ("a link with a port", "https://warp.example:8443/s/t-abc123"),
    ("a link with a path in front", "https://warp.example/tunnels/s/t-abc123"),
    ("a link naming no tunnel", "https://warp.example/"),
    ("a link to a route nobody serves", "https://warp.example/app/other/t-abc123"),
    ("a link with an empty identifier", "https://warp.example/s/"),
    ("a link with an identifier of one character", "https://warp.example/s/a"),
    ("a link with two identifiers", "https://warp.example/s/first/s/second"),
    ("a link with a dotted identifier", "https://warp.example/s/t.abc"),
    ("something that merely contains a scheme marker", "not-a-url://but-has-one"),
    ("a bare path", "/s/t-abc123"),
    ("an identifier that looks like a path", "s/t-abc123"),
]

LINK = "https://warp.example/s/t1"
FILES = {"default": "from-default", "other": "from-other"}

ASKED: list[tuple[str, list[str]]] = [
    ("a link", [LINK]),
    ("a link over cleartext", ["http://warp.example/s/t1"]),
    ("a link with a port", ["https://warp.example:8443/s/t1"]),
    ("a link to an address of a private network", ["http://10.0.0.1:8080/s/t1"]),
    ("a link to the address of every interface", ["http://0.0.0.0:8080/s/t1"]),
    ("a link to another IPv6 address", ["http://[::2]:8080/s/t1"]),
    ("a link to a mapped loopback address", ["http://[::ffff:7f00:1]:8080/s/t1"]),
    ("a link to a name that begins like this machine", ["https://localhost.warp.example/s/t1"]),
    ("a link to a name that ends like this machine", ["https://notlocalhost/s/t1"]),
    ("a link to a name that begins like an address of this machine", ["https://127.0.0.1.warp.example/s/t1"]),
    ("a link whose user is called like this machine", ["https://localhost@warp.example/s/t1"]),
    ("a link whose query names this machine", ["https://warp.example/s/t1?host=localhost"]),
    ("a link to this machine by name", ["http://localhost:8080/s/t1"]),
    ("a link to this machine by name, in capitals", ["http://LOCALHOST:8080/s/t1"]),
    ("a link to this machine by address", ["http://127.0.0.1:8080/s/t1"]),
    ("a link to this machine by another address", ["http://127.8.9.10:8080/s/t1"]),
    ("a link to this machine by its IPv6 address", ["http://[::1]:8080/s/t1"]),
    ("a link and a token", [LINK, "--token", "typed"]),
    ("a link and an empty token", [LINK, "--token", ""]),
    ("a link and a token file", [LINK, "--token-file", "{other}"]),
    ("a link and the default file, by name", [LINK, "--token-file", "{default}"]),
    ("a link and a token file that does not exist", [LINK, "--token-file", "{other}.none"]),
    ("a link and an empty name of a token file", [LINK, "--token-file", ""]),
    ("a link, a token and a token file", [LINK, "--token", "typed", "--token-file", "{other}"]),
    ("a link and another server", [LINK, "--server", "https://mine.example"]),
    ("a link and its own server", [LINK, "--server", "https://warp.example"]),
    ("a link to this machine and another server", ["http://localhost:8080/s/t1", "--server", "https://mine.example"]),
    ("a link and an empty name of a server", [LINK, "--server", ""]),
    ("a link, a server and a token", [LINK, "--server", "https://mine.example", "--token", "typed"]),
    ("an identifier and a server", ["t1", "--server", "https://mine.example"]),
    ("an identifier, a server and a token", ["t1", "--server", "https://mine.example", "--token", "typed"]),
]


def asked(argv: list[str], paths: dict[str, str]) -> dict[str, str | None]:
    """The server that `uterm watch` connects to when it is called with *argv*, and the token it brings."""
    seen: list[WatchApp] = []
    args = _build_parser().parse_args(["watch", *(word.format(**paths) for word in argv)])
    with (
        patch.object(TerminalDefaults, "token_file", lambda: Path(paths["default"])),
        patch.object(WatchApp, "run", lambda app: seen.append(app)),
    ):
        args.func(args)
    [app] = seen
    bearer = app._headers.get("Authorization")
    return {"host": urlsplit(app._ws_url).hostname, "token": bearer and bearer.removeprefix("Bearer ")}


def tokens() -> list[dict[str, object]]:
    with tempfile.TemporaryDirectory() as directory:
        paths = {name: str(Path(directory) / name) for name in FILES}
        for name, token in FILES.items():
            Path(paths[name]).write_text(f"{token}\n")
        return [{"name": name, "argv": argv, **asked(argv, paths)} for name, argv in ASKED]


def request(url: str) -> str:
    return encode_control_frame({"_channel": "http", "type": "http_req", "id": url, "method": "GET", "url": url})


BROKEN = {
    "a length that is no number": "\x10\x02zzzzzzzz:{}",
    "a length in capitals": "\x10\x020000000A:0123456789",
    "a frame that is no object": "\x10\x0200000002:[]",
    "a frame that is no JSON": "\x10\x0200000004:nope",
    "a length that ends inside a character": "\x10\x0200000001:\u00fc",
    "an escape that is none": "\x10x",
}

MESSAGES: list[tuple[str, list[str]]] = [
    ("nothing", [""]),
    ("terminal output", ["output"]),
    ("one request", [request("/a")]),
    ("requests one after the other", [request("/a") + request("/b")]),
    ("a request after characters of two bytes", [request("/\u00fc\u00fc") + request("/b")]),
    ("a request after characters of three bytes", [request("/\u2192\u2192") + request("/b")]),
    ("a request after characters of four bytes", [request("/\U0001f600\U0001f600") + request("/b")]),
    ("terminal output between requests", [request("/a") + "\u00fc\u2192" + request("/b")]),
    ("an escaped byte between requests", [request("/a") + encode_terminal_data("\x10\x02") + request("/b")]),
    (
        "frames of others between requests",
        [request("/a") + encode_control_frame({"type": "hello", "title": "\u00fc"}) + request("/b")],
    ),
    ("a request in two messages", [request("/\u00fc")[:30], request("/\u00fc")[30:] + request("/b")]),
    ("a request whose length is in two messages", [request("/a")[:5], request("/a")[5:]]),
    *((f"{name}, and what follows", [text + request("/a"), request("/b")]) for name, text in BROKEN.items()),
]


def read(messages: list[str]) -> list[list[dict[str, object]]]:
    frames = HttpFrames()
    return [frames.read(message) for message in messages]


def main() -> None:
    corpus = {
        "extracted": [{"name": name, "value": value, "id": extract_tunnel_id(value)} for name, value in VALUES],
        "files": FILES,
        "tokens": tokens(),
        "frames": [{"name": name, "messages": sent, "read": read(sent)} for name, sent in MESSAGES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n")
    print(f"wrote {OUT} ({len(VALUES)} values, {len(ASKED)} calls, {len(MESSAGES)} streams)")


if __name__ == "__main__":
    main()
