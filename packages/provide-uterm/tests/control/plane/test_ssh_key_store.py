#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The SSH key table, the same in memory and in SQLite."""

from __future__ import annotations

from dataclasses import replace
from typing import TYPE_CHECKING, Any

import pytest

from provide.uterm.control.plane import ControlPlaneConfig
from provide.uterm.control.plane.errors import ControlPlaneConflictError
from provide.uterm.control.plane.memory.engine import MemoryControlPlane
from provide.uterm.control.plane.sqlite import SqliteControlPlane
from provide.uterm.control.plane.ssh_key import SshKeyRecord

if TYPE_CHECKING:
    from pathlib import Path


def _record(fingerprint: str = "SHA256:a", **changes: Any) -> SshKeyRecord:
    values: dict[str, Any] = {
        "fingerprint": fingerprint,
        "public_key": "ssh-ed25519 AAAA",
        "key_type": "ssh-ed25519",
        "name": "laptop",
        "subject_id": "alice",
        "tenant_id": "acme",
        "role": "operator",
        "created_at": 100.0,
        "created_by": "alice",
        "last_seen_at": 100.0,
    }
    return SshKeyRecord(**(values | changes))


@pytest.fixture(params=["memory", "sqlite"])
async def plane(request: pytest.FixtureRequest, tmp_path: Path) -> Any:
    engine: Any
    if request.param == "memory":
        engine = MemoryControlPlane(ControlPlaneConfig())
    else:
        engine = SqliteControlPlane(ControlPlaneConfig(database_url=str(tmp_path / "cp.db")))
    await engine.migrate()
    yield engine
    await engine.close()


async def _do(plane: Any, name: str, *args: Any) -> Any:
    tx = await plane.begin()
    result = await getattr(plane.ssh_key_store(tx), name)(*args)
    await tx.commit()
    return result


async def test_a_key_comes_back_as_it_was_stored(plane: Any) -> None:
    plain = _record()
    given = _record(
        "SHA256:b", tenant_id=None, name="café\u00b7", created_by="root", last_used_at=150.5, expires_at=900.25
    )
    assert await _do(plane, "add_ssh_key", plain) is True
    assert await _do(plane, "add_ssh_key", given) is True

    assert await _do(plane, "get_ssh_key", "SHA256:a") == plain
    assert await _do(plane, "get_ssh_key", "SHA256:b") == given
    assert await _do(plane, "get_ssh_key", "SHA256:c") is None
    assert await _do(plane, "count_ssh_keys") == 2


async def test_a_fingerprint_is_taken_once_whoever_asks(plane: Any) -> None:
    first = _record()
    assert await _do(plane, "add_ssh_key", first) is True
    assert await _do(plane, "add_ssh_key", _record(subject_id="mallory", tenant_id="other", role="admin")) is False
    assert await _do(plane, "get_ssh_key", "SHA256:a") == first
    assert await _do(plane, "count_ssh_keys") == 1


async def test_only_the_role_and_the_times_change(plane: Any) -> None:
    await _do(plane, "add_ssh_key", _record())
    changed = _record(
        role="viewer", last_seen_at=200.0, last_used_at=201.0, subject_id="mallory", tenant_id=None, expires_at=1.0
    )
    assert await _do(plane, "update_ssh_key", changed) is True
    assert await _do(plane, "get_ssh_key", "SHA256:a") == replace(
        _record(), role="viewer", last_seen_at=200.0, last_used_at=201.0
    )
    assert await _do(plane, "update_ssh_key", _record("SHA256:b")) is False
    assert await _do(plane, "get_ssh_key", "SHA256:b") is None


async def test_keys_are_listed_by_tenant_and_subject_the_oldest_first(plane: Any) -> None:
    for record in (
        _record("SHA256:c", created_at=1.0),
        _record("SHA256:b", created_at=2.0),
        _record("SHA256:a", created_at=2.0),
        _record("SHA256:d", created_at=0.5, subject_id="bob"),
        _record("SHA256:e", tenant_id="other"),
        _record("SHA256:f", tenant_id=None),
    ):
        await _do(plane, "add_ssh_key", record)

    async def listed(*args: Any) -> list[str]:
        return [record.fingerprint[-1] for record in await _do(plane, "list_ssh_keys", *args)]

    assert await listed("acme") == ["d", "c", "a", "b"]
    assert await listed("acme", "alice") == ["c", "a", "b"]
    assert await listed("acme", "") == []
    assert await listed("other", "alice") == ["e"]
    # No tenant is not every tenant.
    assert await listed(None) == ["f"]
    assert await listed("") == []
    everyone = [record.fingerprint[-1] for record in await _do(plane, "list_every_ssh_key")]
    assert everyone == ["d", "c", "a", "b", "e", "f"]


async def test_a_key_is_removed_once(plane: Any) -> None:
    await _do(plane, "add_ssh_key", _record())
    assert await _do(plane, "delete_ssh_key", "SHA256:a") is True
    assert await _do(plane, "delete_ssh_key", "SHA256:a") is False
    assert await _do(plane, "get_ssh_key", "SHA256:a") is None
    assert await _do(plane, "count_ssh_keys") == 0


async def test_what_is_rolled_back_never_was(plane: Any) -> None:
    tx = await plane.begin()
    await plane.ssh_key_store(tx).add_ssh_key(_record())
    await tx.rollback()
    assert await _do(plane, "count_ssh_keys") == 0


async def test_keys_survive_a_restart_in_sqlite(tmp_path: Path) -> None:
    config = ControlPlaneConfig(database_url=str(tmp_path / "cp.db"))
    first = SqliteControlPlane(config)
    await first.migrate()
    await _do(first, "add_ssh_key", _record())
    await first.close()

    second = SqliteControlPlane(config)
    await second.migrate()
    assert await _do(second, "get_ssh_key", "SHA256:a") == _record()
    await second.close()


async def test_in_memory_two_that_take_a_fingerprint_at_once_do_not_both_get_it() -> None:
    plane = MemoryControlPlane(ControlPlaneConfig())
    one, other = await plane.begin(), await plane.begin()
    assert await plane.ssh_key_store(one).add_ssh_key(_record())
    assert await plane.ssh_key_store(other).add_ssh_key(_record(subject_id="bob"))
    await one.commit()
    with pytest.raises(ControlPlaneConflictError):
        await other.commit()
    assert (await _do(plane, "get_ssh_key", "SHA256:a")).subject_id == "alice"
