#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Files with tokens or logins in them are their owner's alone."""

from __future__ import annotations

import os
import stat
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from provide.uterm.control.plane.sqlite.connection import connect_sqlite
from provide.uterm.file_io import keep_to_owner, write_private

if TYPE_CHECKING:
    from collections.abc import Iterator

posix_only = pytest.mark.skipif(os.name == "nt", reason="Windows has no permission bits")


@pytest.fixture(autouse=True)
def _a_umask_that_hides_nothing() -> Iterator[None]:
    before = os.umask(0)
    yield
    os.umask(before)


def _mode(path: Path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


@posix_only
def test_a_new_file_is_private(tmp_path: Path) -> None:
    path = tmp_path / "token"
    write_private(path, "tökn")
    assert _mode(path) == 0o600
    assert path.read_text(encoding="utf-8") == "tökn"


@posix_only
def test_one_that_others_could_read_is_private_before_it_is_written(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    path = tmp_path / "token"
    path.write_text("a longer one than the next", encoding="utf-8")
    path.chmod(0o644)
    seen = []
    fchmod = os.fchmod
    monkeypatch.setattr(os, "fchmod", lambda fd, mode: (seen.append(path.read_text()), fchmod(fd, mode)))
    write_private(path, "next")
    assert seen == ["a longer one than the next"]
    assert _mode(path) == 0o600
    assert path.read_text(encoding="utf-8") == "next"


@posix_only
@pytest.mark.parametrize("before", [0o644, 0o640, 0o604, 0o666, 0o755, 0o610, 0o601])
def test_what_others_may_use_is_taken_from_them(tmp_path: Path, before: int) -> None:
    path = tmp_path / "plane.db"
    path.touch()
    path.chmod(before)
    keep_to_owner(path)
    assert _mode(path) == 0o600


@posix_only
def test_what_is_the_owners_already_stays_as_it_is(tmp_path: Path) -> None:
    path = tmp_path / "plane.db"
    path.touch()
    path.chmod(0o400)
    keep_to_owner(path)
    assert _mode(path) == 0o400


@posix_only
def test_only_files_are_changed(tmp_path: Path) -> None:
    keep_to_owner(tmp_path / "missing")
    directory = tmp_path / "d"
    directory.mkdir(mode=0o755)
    keep_to_owner(directory)
    assert _mode(directory) == 0o755


@posix_only
def test_a_file_of_somebody_else_is_told_of(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    path = tmp_path / "plane.db"
    path.touch(0o644)

    def refuse(_path: Path, _mode: int) -> None:
        raise PermissionError("not yours")

    monkeypatch.setattr(Path, "chmod", refuse)
    keep_to_owner(path)
    assert "others_may_use_private_file" in caplog.text


@posix_only
async def test_a_new_database_and_its_side_files_are_private(tmp_path: Path) -> None:
    path = tmp_path / "plane.db"
    conn = await connect_sqlite(str(path))
    try:
        await conn.execute("CREATE TABLE t(x)")
        await conn.commit()
        assert {each.name: _mode(each) for each in tmp_path.iterdir()} == {
            "plane.db": 0o600,
            "plane.db-wal": 0o600,
            "plane.db-shm": 0o600,
        }
    finally:
        await conn.close()


@posix_only
async def test_a_database_that_others_could_read_is_put_right(tmp_path: Path) -> None:
    path = tmp_path / "plane.db"
    first = await connect_sqlite(str(path))
    try:
        await first.execute("CREATE TABLE t(x)")
        await first.commit()
        files = [path, tmp_path / "plane.db-wal", tmp_path / "plane.db-shm"]
        for each in files:
            each.chmod(0o644)
        second = await connect_sqlite(str(path))
        await second.close()
        assert [_mode(each) for each in files] == [0o600] * 3
    finally:
        await first.close()


async def test_a_database_in_the_home_directory(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    conn = await connect_sqlite("~/uterm/plane.db")
    await conn.close()
    assert (tmp_path / "uterm" / "plane.db").is_file()
