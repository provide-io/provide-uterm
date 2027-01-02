#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""An interactive attachment must leave its caller's keyboard and display usable."""

import asyncio
import os
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, call

import pytest

from provide.uterm import persistent_worker
from provide.uterm.cli import persistent
from provide.uterm.tunnel import pty_capture

pytestmark = pytest.mark.skipif(os.name != "posix", reason="local worker")

_MODES = b"\x1b[?1;7;25;1000;1002;1003;1004;1005;1006;1015;2004"
_SAVE = _MODES + b"s\x1b[>0u"
_REPAINT = b"\x1b[?1049h\x1b[?1004h\x1b[=3u\x1b[>4;2mready"
_RESTORE = (
    b"\x1b[?1049l\x1b[0m\x1b[?25h\x1b[?1;1000;1002;1003;1004;1005;1006;1015;2004l\x1b[<u\x1b[>4;0m" + _MODES + b"r"
)


@pytest.mark.parametrize("end", ["detach", "bad-frame", "redirected"])
async def test_attach_saves_modes_and_restores_on_error(monkeypatch: pytest.MonkeyPatch, end: str) -> None:
    reader = asyncio.StreamReader()
    reader.feed_data(b"\x1d?" if end == "bad-frame" else _REPAINT)
    writer = Mock(spec=asyncio.StreamWriter)
    monkeypatch.setattr(persistent_worker, "attach", AsyncMock(return_value=(reader, writer)))
    tty = Mock(active=True, write_local=AsyncMock())
    monkeypatch.setattr(pty_capture, "TtyProxy", Mock(return_value=tty))
    loop = asyncio.get_running_loop()
    monkeypatch.setattr(loop, "add_signal_handler", Mock())
    monkeypatch.setattr(loop, "remove_signal_handler", Mock())
    monkeypatch.setattr(persistent, "signal", Mock())

    rx, tx = os.pipe()
    with os.fdopen(rx, "rb") as keyboard, os.fdopen(tx, "wb", buffering=0) as sender:
        stdin = Mock(fileno=keyboard.fileno, isatty=Mock(return_value=True))
        stdout = Mock(isatty=Mock(return_value=end != "redirected"))
        monkeypatch.setattr(persistent, "sys", SimpleNamespace(stdin=stdin, stdout=stdout))
        sender.write(b"\x1d")
        async with asyncio.timeout(2):
            if end == "bad-frame":
                with pytest.raises(ValueError, match="invalid local frame"):
                    await persistent._local(Path("local"), 80, 24)
            else:
                await persistent._local(Path("local"), 80, 24)

    if end == "bad-frame":
        assert tty.write_local.await_args_list == [call(_SAVE), call(_RESTORE)]
        writer.write.assert_not_called()
    else:
        expected = [call(_REPAINT)] if end == "redirected" else [call(_SAVE), call(_REPAINT), call(_RESTORE)]
        assert tty.write_local.await_args_list == expected
        writer.write.assert_called_once_with(persistent_worker.resize_frame(80, 24))
    tty.start.assert_called_once()
    tty.close.assert_called_once()
    writer.close.assert_called_once()
