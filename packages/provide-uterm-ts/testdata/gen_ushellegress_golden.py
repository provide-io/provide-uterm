#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for where the commands of `ushell` may go.

A row is a line typed at a hosted `ushell`, the server's setting
`security.ushell_block_private_addresses` (`block`, null where the config does not
name it) and its `security.egress_proxy_url` (`proxy`). `hosts` says what each
name resolves to; any other cannot be found. `pages` are what the web answers.

`dialled` is every connection made, in order: the `address` and the `url` that was
asked there, or the `proxy` that it went to. `output` is what the shell wrote, up to
the prompt that ends the command: for a recording, the one after its last frame.

* **Off, which it is by default, nothing is refused**, and the shell asks by itself,
  so that `dialled` is null: how a name is resolved then is not the server's.
* **On, a row dials only what was checked**: every address of a name, of a redirect
  too, and an address that hides another. One refused is refused for all.
* **With a proxy a name goes to the proxy as it is**, and an address is still checked.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_ushellegress_golden.py
"""

from __future__ import annotations

import asyncio
import json
import socket
from pathlib import Path
from typing import Any
from unittest import mock

import httpx2

from provide.uterm.server import _http, webhooks
from provide.uterm.server.config_schema_security import SecurityConfig
from provide.uterm.server.ushell_web import ushell_send
from provide.uterm.shell import _http as shell_http
from provide.uterm.shell.terminal import UshellConnector

OUT = Path(__file__).with_name("ushellegress_golden.json")
PROXY = "http://proxy.example:3128"
PUBLIC = "93.184.215.14"
HOSTS = {
    "web.example": [PUBLIC],
    "both.example": [PUBLIC, "10.0.0.5"],
    "inside.example": ["192.168.1.10"],
    "local.example": ["127.0.0.1"],
    "cloud.example": ["169.254.169.254"],
    "carrier.example": ["100.64.0.1"],
    "six.example": ["2606:2800:220:1::1"],
    "hidden.example": ["64:ff9b::a9fe:a9fe"],
    "proxy.example": ["203.0.113.9"],
}


def _page(status: int = 200, body: str = "there", location: str | None = None) -> dict[str, Any]:
    return {"status": status, "body": body, "location": location}


PAGES = {
    "http://web.example/": _page(),
    "http://web.example:8080/x?y=1": _page(body="with a port"),
    "http://six.example/": _page(body="six"),
    f"http://{PUBLIC}/": _page(body="by address"),
    "http://web.example/away": _page(302, "", "http://six.example/"),
    "http://web.example/in": _page(302, "", "http://inside.example/"),
    "http://web.example/meta": _page(307, "", "http://169.254.169.254/latest/meta-data/"),
    "http://web.example/file": _page(301, "", "file:///etc/passwd"),
    "http://web.example/cast": _page(body='{"version": 2, "width": 2, "height": 1}\n[0.0, "o", "hi"]\n'),
    "http://inside.example/": _page(body="secret"),
    "http://127.0.0.1/": _page(body="secret"),
    "http://169.254.169.254/latest/meta-data/": _page(body="secret"),
}

REFUSED = [
    "http://127.0.0.1/",
    "http://127.0.0.1:27780/api/health",
    "http://[::1]/",
    "http://localhost/",
    "http://10.0.0.5/",
    "http://172.16.0.1/",
    "http://192.168.1.10/",
    "http://169.254.0.1/",
    "http://169.254.169.254/latest/meta-data/",
    "http://100.64.0.1/",
    "http://[fd00:ec2::254]/",
    "http://[::ffff:127.0.0.1]/",
    "http://0.0.0.0/",
    "http://inside.example/",
    "http://local.example/",
    "http://cloud.example/",
    "http://carrier.example/",
    "http://both.example/",
    "http://hidden.example/",
    "http://nowhere.example/",
]
Row = tuple[str, bool | None, str | None, str]
ROWS: list[Row] = [
    ("the default, inside", None, None, "fetch http://127.0.0.1/"),
    ("off, inside", False, None, "fetch http://inside.example/"),
    ("off, cloud metadata", False, None, "fetch http://169.254.169.254/latest/meta-data/"),
    ("off, a redirect inside", False, None, "fetch http://web.example/in"),
    ("off, with a proxy", False, PROXY, "fetch http://127.0.0.1/"),
    ("a page", True, None, "fetch http://web.example/"),
    ("a page with a port and a query", True, None, "fetch http://web.example:8080/x?y=1"),
    ("a page at an address", True, None, f"fetch http://{PUBLIC}/"),
    ("a page over IPv6", True, None, "fetch http://six.example/"),
    ("a redirect to another host", True, None, "fetch http://web.example/away"),
    ("a redirect inside", True, None, "fetch http://web.example/in"),
    ("a redirect to cloud metadata, body and all", True, None, "fetch -X POST http://web.example/meta text"),
    ("a redirect to a file", True, None, "fetch http://web.example/file"),
    ("a recording", True, None, "cast --fps 10 http://web.example/cast"),
    ("a recording inside", True, None, "cast http://inside.example/"),
    ("a picture inside", True, None, "render http://inside.example/"),
    *((f"refused: {url}", True, None, f"fetch {url}") for url in REFUSED),
    ("a name by the proxy", True, PROXY, "fetch http://web.example/"),
    ("a name that only the proxy finds", True, PROXY, "fetch http://nowhere.example/"),
    ("a redirect to an address inside, by the proxy", True, PROXY, "fetch http://web.example/meta"),
    ("an address inside, by the proxy", True, PROXY, "fetch http://10.0.0.5/"),
    ("this machine, by the proxy", True, PROXY, "fetch http://localhost/"),
    ("cloud metadata by its name, by the proxy", True, PROXY, "fetch http://metadata.google.internal/"),
    ("an address in another spelling, by the proxy", True, PROXY, "fetch http://0x7f.1/"),
]


async def _resolve(name: str) -> tuple[str, ...]:
    if name not in HOSTS:
        raise socket.gaierror("no such host")
    return tuple(HOSTS[name])


async def _row(name: str, block: bool | None, proxy: str | None, line: str) -> dict[str, Any]:
    dialled: list[dict[str, str]] = []

    def answer(url: str) -> dict[str, Any]:
        return PAGES.get(url, _page(404, "nothing here"))

    async def direct(_transport: Any, request: httpx2.Request) -> httpx2.Response:
        url = str(request.url.copy_with(host=request.headers["host"].partition(":")[0]))
        if "[" in request.headers["host"]:
            url = str(request.url)
        dialled.append({"address": request.url.host, "url": url})
        page = answer(url)
        headers = {"Location": page["location"]} if page["location"] else {}
        return httpx2.Response(page["status"], headers=headers, stream=httpx2.ByteStream(page["body"].encode()))

    async def by_proxy(transport: Any, request: httpx2.Request) -> httpx2.Response:
        dialled.append({"proxy": transport.dialler.addresses[0], "url": str(request.url)})
        page = answer(str(request.url))
        headers = {"Location": page["location"]} if page["location"] else {}
        return httpx2.Response(page["status"], headers=headers, stream=httpx2.ByteStream(page["body"].encode()))

    async def by_itself(_method: str, url: str, _body: Any, max_bytes: int, _timeout_s: float) -> shell_http.Answer:
        page = answer(url)
        return shell_http.Answer(page["status"], page["body"].encode()[:max_bytes], location=page["location"])

    settings: dict[str, Any] = {"egress_proxy_url": proxy}
    if block is not None:
        settings["ushell_block_private_addresses"] = block
    send = ushell_send(SecurityConfig(**settings))
    connector = UshellConnector("s1", config={"send": send})
    await connector.start()
    # The welcome ends with a prompt too, and is no part of what a command writes.
    await connector.poll_messages()
    with (
        mock.patch.object(httpx2.AsyncHTTPTransport, "handle_async_request", direct),
        mock.patch.object(_http._ProxyTransport, "handle_async_request", by_proxy),
        mock.patch.object(webhooks, "_resolve_host", _resolve),
        mock.patch("provide.uterm.server.egress._resolve_cached", _resolve),
        mock.patch.object(shell_http, "_send", by_itself),
    ):
        _echo, *rest = await connector.handle_input(f"{line}\r")
        while not rest or not rest[-1]["data"].endswith("❯\x1b[0m "):  # noqa: RUF001  # the shell's own prompt
            rest += await connector.poll_messages()
    await connector.stop()
    return {
        "name": name,
        "block": block,
        "proxy": proxy,
        "line": line,
        "dialled": dialled if send is not None else None,
        "output": "".join(frame["data"] for frame in rest if frame["type"] == "term"),
    }


async def _build() -> dict[str, Any]:
    return {"hosts": HOSTS, "pages": PAGES, "rows": [await _row(*row) for row in ROWS]}


def main() -> None:
    corpus = asyncio.run(_build())
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['rows'])} rows)")


if __name__ == "__main__":
    main()
