#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A real server and a real gateway in front of it, each on a port of its own."""

from __future__ import annotations

import asyncio
import socket
import time
from contextlib import asynccontextmanager
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

import asyncssh
import uvicorn

from provide.uterm.gateway.key_files import create_keys
from provide.uterm.gateway.server_client import ServerClient, http_client, tls_context
from provide.uterm.gateway.ssh_server import listen
from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import config_from_mapping

from ..server.gateway_helpers import WORKER_TOKEN, logins_by_the_clock, person, session  # noqa: TID252

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator
    from pathlib import Path

    from provide.uterm.gateway.key_files import GatewayKeys

LOOPBACK = "127.0.0.1"
ALICE = person("alice")
ROOT = person("root", "admin")
SESSIONS = [
    session("lobby", "public", auto_start=True, input_mode="open"),
    session("alices", "private", owner="alice"),
    session("bobs", "private", owner="bob"),
]


def new_key(kind: str = "ssh-ed25519", **settings: Any) -> asyncssh.SSHKey:
    return asyncssh.generate_private_key(kind, **settings)


@dataclass
class Live:
    url: str
    app: Any
    keys: GatewayKeys
    gateway: ServerClient
    port: int

    async def ask(self, method: str, path: str, who: dict[str, str], **request: Any) -> Any:
        """What somebody who is signed in at the web page asks."""
        async with http_client(tls_context(None)) as http:
            return await http.request(method, self.url + path, headers=who, **request)

    async def add_key(self, key: asyncssh.SSHKey, who: dict[str, str] = ALICE, **said: Any) -> None:
        body = {"public_key": key.export_public_key().decode(), "name": "laptop"} | said
        answer = await self.ask("POST", "/api/ssh-keys", who, json=body)
        assert answer.status_code == 200, answer.text

    async def remove_key(self, key: asyncssh.SSHKey, who: dict[str, str] = ALICE) -> None:
        answer = await self.ask("DELETE", f"/api/ssh-keys/{key.get_fingerprint()}", who)
        assert answer.status_code == 200, answer.text

    def connect(self, *keys: asyncssh.SSHKey, user: str = "lobby", **options: Any) -> Any:
        """An SSH client that knows the gateway, and nothing of the account it runs in."""
        known = asyncssh.import_known_hosts(f"[{LOOPBACK}]:{self.port} {self.keys.host_key_line}\n")
        settings: dict[str, Any] = {
            "username": user,
            "client_keys": list(keys) or None,
            "known_hosts": known,
            "agent_path": None,
            "config": None,
        }
        return asyncssh.connect(LOOPBACK, self.port, **(settings | options))


@asynccontextmanager
async def live(directory: Path, *, keys: GatewayKeys | None = None, **auth: Any) -> AsyncGenerator[Live]:
    """The gateway is *office*; its new keys are in the directory of that name unless there are *keys* already."""
    keys = keys or create_keys(directory / "office")
    door = socket.create_server((LOOPBACK, 0))
    url = f"http://{LOOPBACK}:{door.getsockname()[1]}"
    config = config_from_mapping(
        {
            "server": {"host": LOOPBACK, "port": door.getsockname()[1], "public_base_url": url},
            "auth": {
                "mode": "header",
                "header_mode_acknowledged": True,
                "worker_bearer_token": WORKER_TOKEN,
                "gateways": [{"id": "office", "public_key": keys.public_pem}],
            }
            | auth,
            "sessions": SESSIONS,
        }
    )
    # As if it had started a while ago: no pass is good in its first seconds.
    begun = [60.0]
    with logins_by_the_clock(lambda: time.time() - sum(begun)):
        app = create_server_app(config, api_only=True)
    begun.clear()
    server = uvicorn.Server(uvicorn.Config(app, log_level="critical", timeout_graceful_shutdown=2))
    serving = asyncio.create_task(server.serve(sockets=[door]))
    while not server.started:
        await asyncio.sleep(0.01)
    gateway = ServerClient(url, "office", keys.pass_key)
    acceptor = await listen(gateway, keys, LOOPBACK, 0)
    try:
        yield Live(url, app, keys, gateway, acceptor.get_port())
    finally:
        acceptor.close()
        await acceptor.wait_closed()
        await gateway.aclose()
        server.should_exit = True
        await serving
