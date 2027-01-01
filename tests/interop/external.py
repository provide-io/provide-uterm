#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check external workers against real loopback hubs. Use the same --cli arguments as worker.py."""

from __future__ import annotations

import argparse
import asyncio
import secrets
import shlex
import socket
import sys
import tempfile
from pathlib import Path

import httpx2 as httpx
from worker import launch

PROGRAM = r"""
import os, sys, tty
assert os.path.samefile('.',sys.argv[1])
assert os.environ['CHECK_LABEL']=='example=value'
assert os.environ['CHECK_SECOND']=='ok'
assert os.get_terminal_size(0)==(91,29)
tty.setraw(0)
os.write(1,b'READY')
while key:=os.read(0,1):
    if key==b'Q':break
    size=os.get_terminal_size(0)
    os.write(1,b'\r\nKEY '+key+f' {size.columns}x{size.lines}'.encode())
"""


async def status(client: httpx.AsyncClient, path: str, *, connected: bool) -> None:
    for _ in range(100):
        data = (await client.get(path)).raise_for_status().json()
        assert data["connector_type"] == "external" and not data["auto_start"]
        assert data["input_mode"] == "hijack"
        if data["connected"] is connected and data["lifecycle_state"] == ("running" if connected else "stopped"):
            return
        await asyncio.sleep(0.1)
    raise AssertionError(f"session failed to reach connected={connected}")


async def pair(client: httpx.AsyncClient, worker: list[str], local: list[str], base: Path, name: str) -> None:
    session = f"/api/sessions/{name}"
    await status(client, session, connected=False)
    path = str(base / "s")
    argv = [
        *worker,
        "worker",
        "--socket",
        path,
        "--id",
        name,
        "--server",
        str(client.base_url).rstrip("/"),
        "--token-file",
        str(base / "worker-token"),
        "--cwd",
        str(base),
        "--env",
        "CHECK_LABEL=example=value",
        "--env",
        "CHECK_SECOND=ok",
        "--cols",
        "91",
        "--rows",
        "29",
        "--",
        sys.executable,
        "-IBu",
        "-c",
        PROGRAM,
        str(base),
    ]
    async with launch(argv) as child:
        await status(client, session, connected=True)
        async with launch(
            [*local, "attach", "--socket", path, "--cols", "99", "--rows", "33"], interactive=True
        ) as viewer:
            assert viewer.stdout and viewer.stdin
            await viewer.stdout.readuntil(b"READY")
            viewer.stdin.write(b"L")
            await viewer.stdout.readuntil(b"KEY L 99x33")
            mode = await client.post(f"/worker/{name}/input_mode", json={"input_mode": "open"})
            assert mode.raise_for_status().json()["input_mode"] == "hijack"
            route = f"/worker/{name}/hijack"
            lease = (
                (await client.post(route + "/acquire", json={"owner": "fixture", "lease_s": 30}))
                .raise_for_status()
                .json()
            )
            held = route + "/" + lease["hijack_id"]
            (await client.post(held + "/send", json={"keys": "H"})).raise_for_status()
            await viewer.stdout.readuntil(b"KEY H 99x33")
            # A cached repaint can arrive before the bridge's debounced update.
            for _ in range(10):
                snap = (await client.get(held + "/snapshot?wait_ms=2000")).raise_for_status().json()["snapshot"]
                if snap and "KEY H 99x33" in snap["screen"]:
                    break
                await asyncio.sleep(0.1)
            else:
                raise AssertionError(f"missing round trip in {str(snap and snap['screen'])[:100]!r}")
            (await client.post(held + "/release", json={})).raise_for_status()
            viewer.stdin.write(b"Q")
            assert await child.wait() == 0
            assert await viewer.wait() == 0
    await status(client, session, connected=False)


async def run(server: str, ports: dict[str, list[str]], base: Path) -> None:
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    token = secrets.token_urlsafe(32)
    (base / "worker-token").write_text(token)
    (base / "worker-token").chmod(0o600)
    cfg = base / "server.toml"
    cfg.write_text(
        f'''[server]
host="127.0.0.1"
port={port}
public_base_url="{url}"
[auth]
mode="dev_token"
worker_bearer_token="{token}"
'''
        + "".join(f'[[sessions]]\nsession_id="outside{i}"\nconnector_type="external"\n' for i in range(len(ports)))
    )
    dev = base / "dev"
    async with (
        launch(["env", f"UTERM_DEV_TOKEN_PATH={dev}", *ports[server], "server", "--config", str(cfg)]) as hub,
        httpx.AsyncClient(base_url=url, trust_env=False) as client,
    ):
        async with asyncio.timeout(30):
            while True:
                if hub.returncode is not None:
                    raise AssertionError(f"{server} failed to start ({hub.returncode})")
                if dev.exists() and dev.stat().st_size:
                    try:
                        if (await client.get("/healthz")).is_success:
                            break
                    except httpx.ConnectError:
                        pass
                await asyncio.sleep(0.1)
        client.headers["Authorization"] = "Bearer " + dev.read_text().strip()
        for i, (name, cli) in enumerate(ports.items()):
            print(f"Testing {name} worker / {server} hub", flush=True)
            async with asyncio.timeout(35):
                await pair(client, cli, ports[server], base, f"outside{i}")
            print(f"PASS {name} worker / {server} hub", flush=True)


async def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", action="append", nargs=2, required=True)
    parser.add_argument("--server", action="append")
    args = parser.parse_args()
    ports = {key: shlex.split(value) for key, value in args.cli}
    if len(ports) != len(args.cli) or not all(ports.values()):
        parser.error("expected distinct names and nonempty commands")
    for server in args.server or ports:
        with tempfile.TemporaryDirectory(prefix="eh-") as directory:
            await run(server, ports, Path(directory))


if __name__ == "__main__":
    asyncio.run(main())
