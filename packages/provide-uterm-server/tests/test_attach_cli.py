#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker attachment must distinguish a rejected viewer, remote EOF and local detach."""

import argparse
import asyncio
import os
import signal
import sys
from pathlib import Path
from unittest.mock import AsyncMock, Mock, call

import pytest

from provide.uterm import persistent_worker
from provide.uterm.cli import persistent
from provide.uterm.tunnel import pty_capture
from provide.uterm.tunnel.pty_capture import TtyProxy

pytestmark = pytest.mark.skipif(os.name != "posix", reason="local worker")


@pytest.mark.asyncio
@pytest.mark.parametrize("phase", ["busy", "closed", "detach", "eof"])
async def test_worker_attachment_end(
    phase: str, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    reader = asyncio.StreamReader()
    writer = Mock(spec=asyncio.StreamWriter)
    monkeypatch.setattr(persistent_worker, "attach", AsyncMock(return_value=(reader, writer)))
    show = AsyncMock()
    monkeypatch.setattr(TtyProxy, "write_local", show)
    if phase != "busy":
        reader.feed_data(b"screen")
    if phase in {"busy", "closed"}:
        reader.feed_eof()

    rx, tx = os.pipe()
    with os.fdopen(rx, "rb") as keyboard, os.fdopen(tx, "wb", buffering=0) as sender:
        monkeypatch.setattr(sys, "stdin", keyboard)
        if phase == "busy":
            sender.write(b"untouched")
            with pytest.raises(ConnectionError, match="worker is busy or unavailable"):
                await asyncio.wait_for(persistent._local(Path("unused")), 2)
            writer.write.assert_not_called()
            show.assert_not_called()
        else:
            if phase == "detach":
                sender.write(b"key\x1dignored")
            if phase == "eof":
                sender.close()
            await asyncio.wait_for(persistent._local(Path("unused")), 2)
            show.assert_awaited_once_with(b"screen")
            if phase == "detach":
                writer.write.assert_called_once_with(b"key")
    writer.close.assert_called_once()
    expected = "worker disconnected (program ended or viewer fell behind)\n" if phase == "closed" else ""
    assert capsys.readouterr().err == expected


def _args(*values: str) -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    persistent.add_worker_commands(parser.add_subparsers())
    return parser.parse_args(values)


@pytest.mark.parametrize("ending", [None, b"\r\n", b"\n"])
def test_worker_cli_options(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, ending: bytes | None) -> None:
    worker = Mock()
    worker.return_value.run = AsyncMock()
    monkeypatch.setattr(persistent_worker, "PersistentWorker", worker)
    options = ["worker", "--socket", "local", "--id", "w", "--server", "http://localhost"]
    if ending is not None:
        path = tmp_path / "example"
        path.write_bytes(b"example" + ending)
        options.extend(["--token-file", str(path)])
    args = _args(
        *options,
        "--env",
        "LANG=C",
        "--env",
        "VAR=x=y",
        "--cwd",
        str(tmp_path),
        "--cols",
        "99",
        "--rows",
        "42",
        "--foreground",
        "#123456",
        "--background",
        "#ab00ff",
        "--",
        "program",
        "--flag",
    )
    args.func(args)
    worker.assert_called_once_with(
        "w",
        Path("local"),
        ["program", "--flag"],
        server="http://localhost",
        token="example" if ending is not None else None,
        cols=99,
        rows=42,
        foreground="#123456",
        background="#ab00ff",
        cwd=str(tmp_path),
        env={"LANG": "C", "VAR": "x=y"},
    )
    worker.return_value.run.assert_awaited_once_with()


def test_worker_rejects_invalid_options(monkeypatch: pytest.MonkeyPatch) -> None:
    base = ["worker", "--socket", "local", "--id", "w"]
    for env in (["--env", "missing"], ["--env", "A=x", "--env", "A=y"]):
        with pytest.raises(SystemExit, match="distinct"):
            persistent._worker(_args(*base, *env, "--", "program"))
    with pytest.raises(SystemExit, match="together"):
        persistent._attach(_args("attach", "--socket", "local", "--rows", "12"))
    args = _args(*base, "--token-file", os.devnull, "--", "program")
    with pytest.raises(SystemExit, match="regular token file"):
        persistent._worker(args)
    monkeypatch.setattr(persistent, "os", argparse.Namespace(name="nt"))
    with pytest.raises(SystemExit, match="require Unix"):
        persistent._worker(args)


@pytest.mark.parametrize("terminate", [True, False])
async def test_worker_cancellation_source(monkeypatch: pytest.MonkeyPatch, terminate: bool) -> None:
    loop = asyncio.get_running_loop()
    register, remove, restore = Mock(), Mock(), Mock()
    monkeypatch.setattr(loop, "add_signal_handler", register)
    monkeypatch.setattr(loop, "remove_signal_handler", remove)
    monkeypatch.setattr(signal, "signal", restore)
    previous = signal.getsignal(signal.SIGTERM)
    started = asyncio.Event()
    worker = Mock()

    async def run() -> None:
        started.set()
        await asyncio.Event().wait()

    worker.run = run
    task = asyncio.create_task(persistent._serve(worker))
    await asyncio.wait_for(started.wait(), 2)
    assert register.call_args.args[0] == signal.SIGTERM
    if terminate:
        stop = register.call_args.args[1]
        stop()
        stop()
        await asyncio.wait_for(task, 2)
    else:
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
    remove.assert_called_once_with(signal.SIGTERM)
    restore.assert_called_once_with(signal.SIGTERM, previous)


@pytest.mark.parametrize("explicit", [False, True])
async def test_attach_resize_with_unpollable_stdin(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, explicit: bool
) -> None:
    loop = asyncio.get_running_loop()
    register, remove, restore = Mock(), Mock(), Mock()
    monkeypatch.setattr(loop, "add_signal_handler", register)
    monkeypatch.setattr(loop, "remove_signal_handler", remove)
    monkeypatch.setattr(signal, "signal", restore)
    monkeypatch.setattr(loop, "add_reader", Mock(side_effect=PermissionError))
    monkeypatch.setattr(loop, "remove_reader", Mock())
    previous = signal.getsignal(signal.SIGWINCH)
    reader = Mock(read=AsyncMock(side_effect=[b"screen", b"next", b""]))
    writer = Mock(drain=AsyncMock())
    writer.is_closing.return_value = False
    writer.transport.get_write_buffer_size.return_value = 0
    tty = Mock(active=True, write_local=AsyncMock())
    tty.term_size.return_value = (700, 0)
    monkeypatch.setattr(pty_capture, "TtyProxy", Mock(return_value=tty))
    monkeypatch.setattr(persistent_worker, "attach", AsyncMock(return_value=(reader, writer)))
    path = tmp_path / "stdin"
    path.write_bytes(b"keys")
    with path.open("rb") as source:
        monkeypatch.setattr(sys, "stdin", Mock(fileno=source.fileno, isatty=Mock(return_value=True)))

        async def drain() -> None:
            if register.called:
                writer.transport.get_write_buffer_size.return_value = 65536
                register.call_args.args[1]()

        writer.drain.side_effect = drain
        dims = (99, 32) if explicit else (None, None)
        await asyncio.wait_for(persistent._local(Path("local"), *dims), 2)
    expected = (99, 32) if explicit else (512, 1)
    assert writer.write.call_args_list == [call(persistent_worker.resize_frame(*expected)), call(b"keys")]
    assert tty.write_local.await_args_list == [call(b"screen"), call(b"next")]
    remove.assert_called_once_with(signal.SIGWINCH)
    restore.assert_called_once_with(signal.SIGWINCH, previous)
    writer.close.assert_called_once()
    tty.close.assert_called_once()


@pytest.mark.asyncio
async def test_attach_answer_only_reaches_worker(monkeypatch: pytest.MonkeyPatch) -> None:
    """Feed a split display command and a split Unicode key through the CLI."""
    reader = asyncio.StreamReader()
    writer = Mock(spec=asyncio.StreamWriter)
    monkeypatch.setattr(persistent_worker, "attach", AsyncMock(return_value=(reader, writer)))
    displayed = asyncio.Event()
    resumed = asyncio.Event()
    partial = asyncio.Event()
    reply = persistent_worker.LocalAttachment.reply

    def observed(client: persistent_worker.LocalAttachment, data: bytes) -> bytes | None:
        result = reply(client, data)
        if result == b"":
            partial.set()
        return result

    monkeypatch.setattr(persistent_worker.LocalAttachment, "reply", observed)

    async def paint(_tty: TtyProxy, data: bytes) -> None:
        if b"Choose?" in data:
            displayed.set()
        elif displayed.is_set():
            resumed.set()

    monkeypatch.setattr(TtyProxy, "write_local", paint)
    reader.feed_data(b"screen")
    rx, tx = os.pipe()
    with os.fdopen(rx, "rb") as keyboard, os.fdopen(tx, "wb", buffering=0) as sender:
        monkeypatch.setattr(sys, "stdin", keyboard)
        async with asyncio.timeout(3), asyncio.TaskGroup() as tasks:
            tasks.create_task(persistent._local(Path("unused")))
            while not writer.drain.await_count:
                await asyncio.sleep(0)
            reader.feed_data(b"\x1d")
            await asyncio.sleep(0)
            reader.feed_data(b"P\0\0\0\x01\0P\0\x07Choose?")
            await displayed.wait()
            sender.write(b"\xc3")
            await partial.wait()
            sender.write(b"\xa9")
            while not writer.write.call_count:
                await asyncio.sleep(0)
            reader.feed_data(b"\x1dE\0\0\0\x01screen")
            await resumed.wait()
            sender.write(b"\x1d")
    writer.write.assert_called_once_with(b"\x1dK\0\0\0\x01\x02\xc3\xa9")
