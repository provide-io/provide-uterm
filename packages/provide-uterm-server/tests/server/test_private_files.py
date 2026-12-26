#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The files of the server with tokens or logins in them are its own alone."""

from __future__ import annotations

import os
import stat
from typing import TYPE_CHECKING

import pytest

from provide.uterm.gateway import _read_token, _write_token
from provide.uterm.server.dev_idp import setup_dev_idp
from provide.uterm.server.models import AuthConfig
from provide.uterm.server.profiles import ConnectionProfile, FileProfileStore

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

pytestmark = pytest.mark.skipif(os.name == "nt", reason="Windows has no permission bits")


@pytest.fixture(autouse=True)
def _a_umask_that_hides_nothing() -> Iterator[None]:
    before = os.umask(0)
    yield
    os.umask(before)


def _mode(path: Path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


def _loose(path: Path, text: str) -> Path:
    path.write_text(text, encoding="utf-8")
    path.chmod(0o644)
    return path


def test_the_dev_token_is_never_for_others(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    path = _loose(tmp_path / "dev_token", "")
    before = []
    fchmod = os.fchmod
    monkeypatch.setattr(os, "fchmod", lambda fd, mode: (before.append(path.read_text()), fchmod(fd, mode)))
    token = setup_dev_idp(AuthConfig(mode="dev_token"), token_path=path)
    assert before == [""]
    assert _mode(path) == 0o600
    assert path.read_text(encoding="utf-8") == token


def test_the_token_of_the_telnet_gateway(tmp_path: Path) -> None:
    path = _loose(tmp_path / "token", '{"token": "old"}')
    assert _read_token(path) == {"token": "old"}
    assert _mode(path) == 0o600
    path.chmod(0o644)
    _write_token(path, "new")
    assert _mode(path) == 0o600
    assert _read_token(path) == {"token": "new"}


async def test_the_profiles(tmp_path: Path) -> None:
    path = _loose(tmp_path / "profiles.json", "[]")
    store = FileProfileStore(tmp_path)
    assert _mode(path) == 0o600
    # One that was cut off while it wrote left this.
    _loose(tmp_path / "profiles.tmp", "[")
    await store.create_profile(
        ConnectionProfile(profile_id="p1", name="p", connector_type="ssh", owner="o", created_at=1.0, updated_at=1.0)
    )
    assert _mode(path) == 0o600
    assert [each.name for each in await store.list_profiles()] == ["p"]
