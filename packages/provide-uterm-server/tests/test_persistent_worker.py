#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Local worker lifecycle on a real PTY."""

import asyncio
import os
import tempfile
from pathlib import Path

import pytest

from provide.uterm.persistent_worker import PersistentWorker, attach

pytestmark = pytest.mark.skipif(os.name != "posix", reason="Unix PTY")


@pytest.mark.asyncio
async def test_worker() -> None:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        worker = PersistentWorker(
            "demo-1",
            path,
            ["/bin/sh", "-c", "printf before; read -r msg; printf '\\033[2J\\033[Hafter:%s' \"$msg\"; read -r msg"],
        )
        task = asyncio.create_task(worker.run())
        try:
            async with asyncio.timeout(8):
                while not path.exists():
                    if task.done():
                        task.result()
                    await asyncio.sleep(0.01)
                r, w = await attach(path)
                await r.readuntil(b"before")
                w.write(b"hello\n")
                await r.readuntil(b"after:hello")
                w.close()
                await w.wait_closed()
                while True:
                    r, w = await attach(path)
                    if await r.read(1):
                        break
                    w.close()
                assert b"before" not in await r.readuntil(b"after:hello")
                w.close()
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        assert not path.exists()


@pytest.mark.asyncio
async def test_invalid() -> None:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        path.write_text("keep")
        for name in ("", "..", "name/other", "a b", "x" * 65):
            with pytest.raises(ValueError):
                PersistentWorker(name, path, ["cat"])
        with pytest.raises(ValueError):
            await attach(path)
        with pytest.raises(OSError):
            await PersistentWorker("demo", path, ["cat"]).run()
        assert path.read_text() == "keep"


def test_server_and_token_limits() -> None:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        for server in (
            None,
            "ftp://example.org",
            "https://",
            "http://host:0",
            "ws://user@host",
            "ws://host?",
            "ws://host#",
        ):
            with pytest.raises(ValueError):
                PersistentWorker("demo", path, ["cat"], server=server, token="fixture")
        for token in ("", "two words", "x\n", "λ", "x" * 8193):
            with pytest.raises(ValueError):
                PersistentWorker("demo", path, ["cat"], server="wss://example.org", token=token)
        PersistentWorker("demo", path, ["cat"], server="wss://example.org", token="x" * 8192)


@pytest.mark.asyncio
async def test_socket_generation() -> None:
    import socket

    from provide.uterm._worker_socket import owner_path, recover

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        owner = owner_path(path)
        marker = path.with_name(f"w.uterm-v1-2147483647-{'a' * 32}")
        with socket.socket(socket.AF_UNIX) as live:
            live.bind(os.fspath(path))
            live.listen(2)
            path.chmod(0o600)
            recover(path)
            owner.hardlink_to(path)
            recover(path)
            assert owner.samefile(path)
            owner.rename(marker)
            recover(path)
            assert marker.samefile(path)
        await PersistentWorker("replacement", path, ["/usr/bin/true"]).run()
        assert not path.exists() and not marker.exists()
