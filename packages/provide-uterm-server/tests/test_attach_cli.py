#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Worker attachment must distinguish a rejected viewer, remote EOF and local detach."""

import asyncio
import os
import sys
from pathlib import Path
from unittest.mock import AsyncMock, Mock

import pytest

from provide.uterm import persistent_worker
from provide.uterm.cli.persistent import _local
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
                await asyncio.wait_for(_local(Path("unused")), 2)
            writer.write.assert_not_called()
            show.assert_not_called()
        else:
            if phase == "detach":
                sender.write(b"key\x1dignored")
            if phase == "eof":
                sender.close()
            await asyncio.wait_for(_local(Path("unused")), 2)
            show.assert_awaited_once_with(b"screen")
            if phase == "detach":
                writer.write.assert_called_once_with(b"key")
    writer.close.assert_called_once()
    expected = "worker disconnected (program ended or viewer fell behind)\n" if phase == "closed" else ""
    assert capsys.readouterr().err == expected
