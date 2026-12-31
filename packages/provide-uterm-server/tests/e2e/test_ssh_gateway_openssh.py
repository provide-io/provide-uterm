#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""OpenSSH's own client, ``uterm gateway run`` and a server: three programs, as people run them."""

from __future__ import annotations

import asyncio
import os
import shutil
import sys
import time
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.gateway.server_client import http_client, tls_context
from provide.uterm.server.gateway_pass import ACT_KEY, ACT_OPEN, make_pass, pass_audience
from tests.gateway.live import ALICE, LOOPBACK, live

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator
    from pathlib import Path

    from tests.gateway.live import Live

SSH, SSH_KEYGEN = shutil.which("ssh"), shutil.which("ssh-keygen")
pytestmark = pytest.mark.skipif(not SSH or not SSH_KEYGEN, reason="OpenSSH is not installed")

TIMEOUT_S = 30
GREETING = "Signed in as alice (operator)\r\n"
PROMPT = "user> "


@asynccontextmanager
async def _program(directory: Path, *argv: str) -> AsyncGenerator[Program]:
    """Run a program with nothing of the account's environment; it is gone when this is left."""
    environment = {"PATH": os.environ["PATH"], "HOME": str(directory), "LANG": "C.UTF-8", "TERM": "xterm"}
    process = await asyncio.create_subprocess_exec(
        *argv,
        env=environment,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    try:
        yield Program(process)
    finally:
        if process.returncode is None:
            process.kill()
        await asyncio.wait_for(process.communicate(), TIMEOUT_S)


class Program:
    def __init__(self, process: asyncio.subprocess.Process) -> None:
        self.process = process

    async def until(self, text: str) -> str:
        assert self.process.stdout is not None
        seen = b""
        async with asyncio.timeout(TIMEOUT_S):
            while text.encode() not in seen:
                piece = await self.process.stdout.read(65536)
                assert piece, f"it ended after {seen!r} and {await self.said()!r}"
                seen += piece
        return seen.decode()

    async def type(self, text: str) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write(text.encode())
        await self.process.stdin.drain()

    async def said(self) -> str:
        """What is on the standard error of a program that ends."""
        assert self.process.stderr is not None
        return (await asyncio.wait_for(self.process.stderr.read(), TIMEOUT_S)).decode()

    async def ended(self) -> int:
        return await asyncio.wait_for(self.process.wait(), TIMEOUT_S)


class Gateway:
    """``uterm gateway run``, and the ``ssh`` of somebody who knows its host key."""

    def __init__(self, at: Live, directory: Path, port: int) -> None:
        self.at, self.directory = at, directory
        (directory / "known_hosts").write_text(f"[{LOOPBACK}]:{port} {at.keys.host_key_line}\n")
        (directory / "config").write_text(
            f"Host gateway\n HostName {LOOPBACK}\n Port {port}\n User nobody\n"
            f" UserKnownHostsFile {directory}/known_hosts\n GlobalKnownHostsFile /dev/null\n"
            " StrictHostKeyChecking yes\n IdentityAgent none\n IdentitiesOnly yes\n BatchMode yes\n"
            f" ConnectTimeout {TIMEOUT_S}\n"
        )

    async def key(self, name: str, *kind: str) -> Path:
        """A new key pair made by ``ssh-keygen``."""
        file = self.directory / name
        kind = kind or ("ed25519",)
        async with _program(
            self.directory, str(SSH_KEYGEN), "-q", "-t", *kind, "-N", "", "-C", name, "-f", str(file)
        ) as program:
            assert await program.ended() == 0, await program.said()
        return file

    async def add(self, file: Path) -> str:
        """Register a key as alice; its fingerprint."""
        line = file.with_suffix(".pub").read_text()
        answer = await self.at.ask("POST", "/api/ssh-keys", ALICE, json={"public_key": line, "name": file.name})
        assert answer.status_code == 200, answer.text
        fingerprint: str = answer.json()["fingerprint"]
        return fingerprint

    async def remove(self, fingerprint: str) -> None:
        answer = await self.at.ask("DELETE", f"/api/ssh-keys/{fingerprint}", ALICE)
        assert answer.status_code == 200, answer.text

    def ssh(self, *argv: str, keys: list[Path]) -> Any:
        identities = [word for key in keys for word in ("-i", str(key))]
        return _program(self.directory, str(SSH), "-F", str(self.directory / "config"), *identities, *argv)


@asynccontextmanager
async def _gateway(directory: Path) -> AsyncGenerator[Gateway]:
    async with live(directory) as at:
        run = ("gateway", "run", "--server", at.url, "--id", "office", "--keys", str(directory / "office"))
        python = (sys.executable, "-c", "from provide.uterm.cli import main; main()")
        async with _program(directory, *python, *run, "--bind", LOOPBACK, "--port", "0") as program:
            first = (await program.until("host key")).splitlines()
            [line] = [line for line in first if line.startswith("uterm gateway")]
            yield Gateway(at, directory, int(line.split("ssh://")[1].split()[0].rsplit(":", 1)[1]))


async def test_a_known_key_opens_a_session(tmp_path: Path) -> None:
    async with _gateway(tmp_path) as gateway:
        for kind in (("ed25519",), ("ecdsa", "-b", "384"), ("rsa", "-b", "3072")):
            key = await gateway.key(kind[0], *kind)
            await gateway.add(key)
            async with gateway.ssh("-tt", "lobby@gateway", keys=[key]) as ssh:
                assert (await ssh.until(PROMPT)).startswith(GREETING)
                await ssh.type(f"/say hello from {kind[0]}\r")
                assert "hello" in await ssh.until(f"hello from {kind[0]}")


async def test_an_unknown_key_is_refused_with_the_way_out(tmp_path: Path) -> None:
    async with _gateway(tmp_path) as gateway:
        key = await gateway.key("stranger")
        async with _program(tmp_path, str(SSH_KEYGEN), "-l", "-f", f"{key}.pub") as program:
            fingerprint = (await program.until("\n")).split()[1]
        async with gateway.ssh("-tt", "lobby@gateway", keys=[key]) as ssh:
            assert await ssh.ended() == 255
            said = await ssh.said()
        assert f"The key {fingerprint} is not known here" in said
        assert f"Sign in and look at {gateway.at.url}/app/ssh-keys" in said
        assert "Permission denied (publickey)." in said


async def test_the_second_of_two_keys_gets_in(tmp_path: Path) -> None:
    async with _gateway(tmp_path) as gateway:
        stranger, known = await gateway.key("stranger"), await gateway.key("known")
        await gateway.add(known)
        async with gateway.ssh("-tt", "lobby@gateway", keys=[stranger, known]) as ssh:
            assert (await ssh.until(PROMPT)).startswith(GREETING)


async def test_the_list_of_sessions(tmp_path: Path) -> None:
    async with _gateway(tmp_path) as gateway:
        key = await gateway.key("laptop")
        await gateway.add(key)
        for user in ("gateway", "bobs@gateway"):
            async with gateway.ssh("-tt", user, keys=[key]) as ssh:
                shown = await ssh.until("leave: ")
                assert "   1  The alices  (alices)\r\n   2  The lobby  (lobby)\r\n" in shown
                assert "bobs" not in shown
                await ssh.type("2\r")
                assert "\x1b[1;36mThe lobby\x1b[0m" in await ssh.until(PROMPT)
        async with gateway.ssh("-tt", "gateway", keys=[key]) as ssh:
            await ssh.until("leave: ")
            await ssh.type("q\r")
            assert await ssh.ended() == 0


async def test_removing_the_key_ends_the_session(tmp_path: Path) -> None:
    async with _gateway(tmp_path) as gateway:
        key = await gateway.key("laptop")
        fingerprint = await gateway.add(key)
        async with gateway.ssh("-tt", "lobby@gateway", keys=[key]) as ssh:
            await ssh.until(PROMPT)
            await gateway.remove(fingerprint)
            await ssh.until("The server has ended this connection: this SSH key was removed\r\n")
            assert await ssh.ended() == 1
        async with gateway.ssh("-tt", "lobby@gateway", keys=[key]) as ssh:
            assert await ssh.ended() == 255


async def test_nothing_but_a_shell(tmp_path: Path) -> None:
    async with _gateway(tmp_path) as gateway:
        key = await gateway.key("laptop")
        await gateway.add(key)
        for wish in (["gateway", "id"], ["-s", "gateway", "sftp"], ["-W", f"{LOOPBACK}:22", "gateway"]):
            async with gateway.ssh(*wish, keys=[key]) as ssh:
                assert await ssh.ended() == 255, wish
                assert ssh.process.stdout is not None
                assert await ssh.process.stdout.read() == b""


async def test_a_pass_is_good_once_and_at_one_server(tmp_path: Path) -> None:
    async with live(tmp_path) as at, live(tmp_path, keys=at.keys) as other:

        def header(audience: str, act: str, **said: Any) -> dict[str, str]:
            fingerprint = "SHA256:" + "A" * 43
            authorization = make_pass(
                at.keys.pass_key,
                gateway="office",
                audience=pass_audience(audience),
                act=act,
                fingerprint=fingerprint,
                address=LOOPBACK,
                now=time.time(),
                **said,
            )
            return {"authorization": authorization}

        async with http_client(tls_context(None)) as http:

            async def status(url: str, headers: dict[str, str]) -> int:
                answer = await http.post(f"{url}/api/gateway/key", headers=headers)
                return int(answer.status_code)

            one = header(at.url, ACT_KEY)
            assert [await status(at.url, one), await status(at.url, one)] == [200, 401]
            elsewhere = header(at.url, ACT_KEY)
            assert await status(other.url, elsewhere) == 401
            # The other server did not use it up, and would take one of its own.
            assert await status(at.url, elsewhere) == 200
            assert await status(other.url, header(other.url, ACT_KEY)) == 200
            assert await status(at.url, header(at.url, ACT_OPEN, session_id="lobby")) == 401
