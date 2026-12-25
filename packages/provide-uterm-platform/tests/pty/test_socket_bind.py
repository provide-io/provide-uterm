#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who may connect to the capture and notify sockets, from the moment they exist."""

from __future__ import annotations

import os
import socket
import stat
import tempfile
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.pty.capture import CaptureSocket
from provide.uterm.pty.pam_listener import PamNotifyListener
from provide.uterm.pty.socket_utils import bind_with_mode

Start = Callable[[str], Any]

SOCKETS: list[tuple[Start, int]] = [
    (lambda path: CaptureSocket(path), 0o600),
    (lambda path: CaptureSocket(path, mode=0o660), 0o660),
    (PamNotifyListener, 0o600),
]


@pytest.fixture
def path() -> Iterator[str]:
    with tempfile.TemporaryDirectory() as directory:  # short enough for a socket, unlike tmp_path
        yield str(Path(directory) / "s.sock")


async def _started(make: Start, path: str) -> Any:
    made = make(path)
    await (made.start(AsyncMock()) if isinstance(made, PamNotifyListener) else made.start())
    return made


@pytest.mark.parametrize(("make", "mode"), SOCKETS)
@pytest.mark.parametrize("umask", [0o000, 0o077])
async def test_a_socket_has_its_mode_whatever_the_umask(path: str, make: Start, mode: int, umask: int) -> None:
    before = os.umask(umask)
    try:
        started = await _started(make, path)
    finally:
        os.umask(before)
    assert stat.S_IMODE(Path(path).stat().st_mode) == mode
    await started.stop()


@pytest.mark.parametrize(("make", "mode"), SOCKETS)
async def test_the_umask_of_the_process_is_left_alone(
    path: str, make: Start, mode: int, monkeypatch: pytest.MonkeyPatch
) -> None:
    # It is every thread's: a directory that one makes meanwhile could not be entered.
    changed: list[int] = []
    real = os.umask
    monkeypatch.setattr(os, "umask", lambda mask: changed.append(mask) or real(mask))
    started = await _started(make, path)
    await started.stop()
    assert changed == []


@pytest.mark.parametrize(("make", "mode"), SOCKETS)
async def test_nobody_connects_before_the_mode_is_set(
    path: str, make: Start, mode: int, monkeypatch: pytest.MonkeyPatch
) -> None:
    tried: list[int] = []
    real = os.chmod

    def chmod(target: str, asked: int) -> None:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as early, pytest.raises(ConnectionRefusedError):
            early.connect(target)
        tried.append(asked)
        real(target, asked)

    monkeypatch.setattr(os, "chmod", chmod)
    started = await _started(make, path)
    await started.stop()
    assert tried == [mode]


def test_a_socket_whose_mode_cannot_be_set_is_closed(path: str, monkeypatch: pytest.MonkeyPatch) -> None:
    made: list[socket.socket] = []
    real = socket.socket.bind

    def bind(self: socket.socket, address: Any) -> None:
        made.append(self)
        real(self, address)

    def chmod(*_args: Any) -> None:
        raise PermissionError("no")

    monkeypatch.setattr(socket.socket, "bind", bind)
    monkeypatch.setattr(os, "chmod", chmod)
    with pytest.raises(PermissionError):
        bind_with_mode(path, 0o600)
    assert [sock.fileno() for sock in made] == [-1]
