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

from provide.uterm.persistent_worker import LocalAttachment, PersistentWorker, attach, resize_frame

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


@pytest.mark.asyncio
async def test_worker_host_api() -> None:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        received = bytearray()
        env = {"UTERM_TEST_WORKER": "private"}
        worker = PersistentWorker(
            "test",
            path,
            [
                "/bin/sh",
                "-c",
                'printf "%s:" "$UTERM_TEST_WORKER"; stty size; read a; echo "$a"; stty size; read b; stty size; read c',
            ],
            cwd=directory,
            env=env,
            cols=95,
            rows=33,
            remote_filter=lambda _: "[hidden]",
        )
        env.clear()
        worker.add_watch(lambda snapshot, data: received.extend(data), interval_s=0)
        task = asyncio.create_task(worker.run())
        try:
            async with asyncio.timeout(12):

                async def shown(text: str) -> None:
                    while text not in worker.snapshot()["screen"]:
                        if task.done():
                            task.result()
                            pytest.fail("worker exited")
                        await asyncio.sleep(0.01)

                await shown("private:33 95")
                assert not worker.attached
                assert received and b"private" not in received
                assert "private" not in worker.session.emulator.get_snapshot()["screen"]
                await worker.resize(92, 25)
                await worker.send("host\n")
                await shown("25 92")
                reader, writer = await attach(path)
                await reader.readuntil(b"25 92")
                assert worker.attached
                frame = resize_frame(96, 32)
                writer.write(frame[:2])
                await writer.drain()
                writer.write(frame[2:] + b"local\n")
                await shown("32 96")
                assert worker.snapshot()["cols"] == 96
                writer.write(b"\x1d?")
                await reader.read()
                writer.close()
                assert not worker.attached
        finally:
            await asyncio.wait_for(worker.shutdown(), 5)
            await task
        assert not path.exists()
        await worker.shutdown()
        with pytest.raises(RuntimeError):
            await worker.send("closed")


@pytest.mark.asyncio
async def test_filter_exception_does_not_fall_back_to_raw() -> None:
    def error(_: str) -> str:
        raise ValueError("filter unavailable")

    with tempfile.TemporaryDirectory() as directory:
        received = bytearray()
        worker = PersistentWorker(
            "filtered", Path(directory) / "w", ["/bin/sh", "-c", "printf private"], remote_filter=error
        )
        worker.add_watch(lambda snapshot, data: received.extend(data), interval_s=0)
        await asyncio.wait_for(worker.run(), 5)
        assert "private" in worker.snapshot()["screen"]
        assert "private" not in worker.session.emulator.get_snapshot()["screen"]
        assert not received


def test_host_arguments() -> None:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        with pytest.raises(ValueError):
            PersistentWorker("one", path, ["cat"], cwd="relative")
        with pytest.raises(ValueError):
            PersistentWorker("one", path, ["cat"], env={"BAD KEY": ""})
        with pytest.raises(ValueError):
            PersistentWorker("one", path, ["cat"], cols=513)
        with pytest.raises(ValueError):
            resize_frame(80, 0)


def test_prompt_split_reply() -> None:
    view = LocalAttachment()
    frame = b"\x1dP\x00\x00\x00\x05\x00\x50\x00\x02Y?"
    assert not view.display(frame[:3])
    assert b"Y?" in view.display(frame[3:])
    assert view.reply(b"\xce") == b""
    assert view.reply(b"\xbbextra") == b"\x1dK\x00\x00\x00\x05\x02\xce\xbb"
    assert view.reply(b"still waiting") == b""
    assert view.display(b"\x1dE\x00\x00\x00\x05\x1d\x1d") == b"\x1d"
    assert view.reply(b"again") is None
    with pytest.raises(ValueError):
        view.display(b"\x1d?")


@pytest.mark.asyncio
async def test_prompt_attach_lifecycle() -> None:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "w"
        events: list[bool] = []
        worker = PersistentWorker(
            "test",
            path,
            ["/bin/sh", "-c", r"printf '\033[?1049h\033[?1006h\033[?25l\033[31mHELLO'; read a; exit 17"],
            on_attachment=events.append,
            remote_filter=lambda text: text.replace("HELLO", "WORLD"),
        )
        task = asyncio.create_task(worker.run())
        try:
            async with asyncio.timeout(10):
                while "HELLO" not in worker.snapshot()["screen"]:
                    await asyncio.sleep(0.01)
                assert "HELLO" not in worker.remote_repaint()
                assert "WORLD" in worker.remote_repaint()
                assert await worker.prompt("Choose?") is None
                reader, writer = await attach(path)
                paint = await reader.readuntil(b"\x1b[?25l")
                assert b"\x1b[?1049h" in paint and b"\x1b[?1006h" in paint
                assert events == [True]
                assert await worker.prompt("Timeout?", timeout=0.01) is None
                await reader.readuntil(b"\x1b[?25l")
                ask = asyncio.create_task(worker.prompt("Answer?"))
                await reader.readuntil(b"\x1dP")
                number = await reader.readexactly(4)
                writer.write(b"\x1dK\x00\x00\x00\x01\x01N")
                writer.write(b"\x1dK" + number + b"\x01Y")
                assert await ask == "Y"
                await reader.readuntil(b"\x1b[?25l")
                lost = asyncio.create_task(worker.prompt("Disconnect?"))
                await reader.readuntil(b"\x1dP")
                writer.close()
                assert await lost is None
                assert events == [True, False]
                await worker.send("done\n")
                await task
                assert worker.exit_code == 17
        finally:
            await worker.shutdown()
            await task
