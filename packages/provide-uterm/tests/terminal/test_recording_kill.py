#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Mutation-killing suite for the security-hardening helpers in ``recording``.

``test_recording_local.py`` / ``test_recording_stores.py`` exercise the
store behaviour but cannot pin the *syscall arguments* that carry the security
intent — the directory/file modes (re-tightened by ``chmod``/``fchmod``, so the
final state is identical regardless), the ``O_NOFOLLOW`` flag, the ``S_ISREG``
rejection, and the explicit ``utf-8`` encoding. This suite wraps the syscalls
to assert those exact arguments (a wrapped ``MagicMock`` delegates to the real
call so behaviour is preserved) and adds behavioural symlink/non-regular tests.
"""

from __future__ import annotations

import json
import os
import stat
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock

import pytest

from provide.uterm import file_io, recording
from provide.uterm.recording import (
    InMemoryRecordingStore,
    LocalFileRecordingStore,
    _ensure_owner_only_dir,
    _open_append_owner_only,
)

# O_NOFOLLOW has no Windows equivalent; secure_create() omits it there (see
# file_io.py), so the exact-flags pin below only holds on platforms that have it.
_OPEN_FLAGS = os.O_WRONLY | os.O_CREAT | os.O_APPEND | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)


# == _ensure_owner_only_dir ==================================================


def test_ensure_owner_only_dir_creates_and_retightens_0o700(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """mkdir is asked for mode 0o700 AND chmod re-tightens to 0o700.

    Pins the mkdir ``mode`` (removed / 0o701) and the explicit ``chmod(0o700)``.
    """
    mkdir = MagicMock()
    chmod = MagicMock()
    monkeypatch.setattr(Path, "mkdir", mkdir)
    monkeypatch.setattr(Path, "chmod", chmod)

    _ensure_owner_only_dir(tmp_path / "rec")

    mkdir.assert_called_once_with(mode=0o700, parents=True, exist_ok=True)
    chmod.assert_called_once_with(0o700)


# == _open_append_owner_only =================================================


@pytest.mark.skipif(sys.platform == "win32", reason="pins O_NOFOLLOW + fchmod, neither exists on Windows")
def test_open_uses_nofollow_append_and_owner_only(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """The fd is opened O_NOFOLLOW|O_CREAT|O_WRONLY|O_APPEND, mode 0o600, fchmod
    0o600, and wrapped for append in utf-8 — pinning every security-bearing arg.
    """
    path = tmp_path / "s.jsonl"
    opener = MagicMock(wraps=os.open)
    chmoder = MagicMock(wraps=os.fchmod)
    fdopener = MagicMock(wraps=os.fdopen)
    sink_os = SimpleNamespace(**vars(os))
    sink_os.open = opener
    sink_os.fchmod = chmoder
    sink_os.fdopen = fdopener
    monkeypatch.setattr(file_io, "os", sink_os)

    f = _open_append_owner_only(path)
    try:
        opener.assert_any_call(path, _OPEN_FLAGS, 0o600)  # flags (kills `&`) + create mode
        assert chmoder.call_args.args[1] == 0o600  # re-tighten mode
        assert fdopener.call_args.args[1] == "a"  # append
        assert fdopener.call_args.kwargs.get("encoding") == "utf-8"  # exact encoding
    finally:
        f.close()


def test_open_refuses_symlink_target(tmp_path: Path) -> None:
    """A symlink at the recording path is refused: O_NOFOLLOW on POSIX, a
    pre-open is_symlink() check on Windows (see file_io.secure_create)."""
    real = tmp_path / "real.jsonl"
    real.write_text("", encoding="utf-8")
    link = tmp_path / "link.jsonl"
    try:
        link.symlink_to(real)
    except OSError as exc:
        # Creating a symlink itself needs Developer Mode/admin on Windows;
        # skip there rather than fail on an environment limitation unrelated
        # to what this test actually verifies.
        pytest.skip(f"cannot create symlinks in this environment: {exc}")
    with pytest.raises(OSError):
        _open_append_owner_only(link)


def test_open_refuses_non_regular_sink_naming_path(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """A non-regular sink is rejected with an OSError that names the path.

    Pins ``OSError(f"…{path}")`` (vs ``OSError(None)``) and the ``os.close(fd)``
    cleanup (vs ``os.close(None)`` → a TypeError that pytest.raises(OSError)
    would not catch).
    """
    path = tmp_path / "s.jsonl"
    # pytest's capture also calls os.fstat. Only the sink should look like a FIFO.
    sink_os = SimpleNamespace(**vars(os))
    sink_os.fstat = lambda _fd: SimpleNamespace(st_mode=stat.S_IFIFO)
    monkeypatch.setattr(file_io, "os", sink_os)
    with pytest.raises(OSError) as excinfo:
        _open_append_owner_only(path)
    assert str(path) in str(excinfo.value)


# == get_entries (utf-8 read) ================================================


async def test_get_entries_reads_utf8_tail_and_offset(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """Both the tail and the offset read paths open the file as utf-8.

    Wraps ``Path.open`` to record the encoding so the exact ``"utf-8"`` literal
    is pinned (None → locale; "UTF-8" → wrong literal).
    """
    store = LocalFileRecordingStore(tmp_path)
    await store.start_session("sess", {"k": "v"})
    await store.append_events("sess", [{"ts": 1.0, "event": "e", "data": {"x": 1}}])
    await store.end_session("sess")

    real_open = Path.open
    encodings: list[str | None] = []

    def _wrapped(self: Path, *args: object, **kwargs: object) -> object:
        encodings.append(kwargs.get("encoding"))  # type: ignore[arg-type]
        return real_open(self, *args, **kwargs)

    monkeypatch.setattr(Path, "open", _wrapped)

    tail = await store.get_entries("sess")  # offset=None → tail path
    offset = await store.get_entries("sess", offset=0)  # offset path
    assert tail and offset  # both read something
    assert encodings  # the reads happened through the wrapper
    assert all(enc == "utf-8" for enc in encodings)  # exact literal, both branches


async def test_in_memory_store_get_entries_basic() -> None:
    """Cheap parity check that the in-memory store paginates without file I/O."""
    store = InMemoryRecordingStore()
    await store.start_session("s", {})
    await store.append_events("s", [{"ts": 1.0, "event": "e", "data": {}}])
    assert len(await store.get_entries("s")) >= 1


async def test_in_memory_store_retires_what_it_has_and_what_it_has_not() -> None:
    store = InMemoryRecordingStore()
    await store.start_session("s", {})
    for _ in range(2):
        await store.retire_session("s")
        assert (await store.recording_meta("s"))["exists"] is False


# == _instance_on_file =======================================================


@pytest.mark.parametrize("missing", [(), ("O_NOFOLLOW",), ("O_NONBLOCK",), ("O_NOFOLLOW", "O_NONBLOCK")])
def test_the_instance_is_read_with_the_flags_the_platform_has(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, missing: tuple[str, ...]
) -> None:
    """Here, so that it comes before the test with a FIFO, whose open would not end without them."""
    path = tmp_path / "s.jsonl"
    path.write_text(json.dumps({"ts": 0, "event": "log_start", "data": {"instance": "i1"}}) + "\n")
    flags: list[int] = []
    real_open = os.open

    def spy(p: Any, f: int, *args: Any) -> int:
        flags.append(f)
        return real_open(p, f, *args)

    reader_os = SimpleNamespace(**vars(os))
    for name in missing:
        monkeypatch.delattr(reader_os, name, raising=False)
    reader_os.open = spy
    monkeypatch.setattr(recording, "os", reader_os)
    assert recording._instance_on_file(path) == "i1"
    assert flags == [os.O_RDONLY | getattr(reader_os, "O_NOFOLLOW", 0) | getattr(reader_os, "O_NONBLOCK", 0)]
