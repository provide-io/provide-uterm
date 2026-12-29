#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The rules of registered SSH keys, away from the web."""

from __future__ import annotations

import asyncio
from typing import Any

import pytest

from provide.uterm.control.plane import ControlPlaneConfig
from provide.uterm.control.plane.memory import MemoryControlPlane
from provide.uterm.server import ssh_keys
from provide.uterm.server.bridge.identity import Principal
from provide.uterm.server.ssh_key_text import parse_public_key
from provide.uterm.server.ssh_keys import (
    SshKeys,
    TooManySshKeysError,
    highest_role,
    is_ordinary_sign_in,
    lower_role,
)

from .gateway_helpers import DAY, fingerprint, key_line


def _person(subject: str = "alice", *roles: str, tenant: str | None = "acme", **more: Any) -> Principal:
    return Principal(subject_id=subject, tenant_id=tenant, roles=frozenset(roles or ("operator",)), **more)


class Clock:
    now = 1000.0

    def __call__(self) -> float:
        return self.now


def _keys(max_idle_days: int = 30) -> tuple[SshKeys, Clock]:
    clock = Clock()
    return SshKeys(MemoryControlPlane(ControlPlaneConfig()), max_idle_days=max_idle_days, clock=clock), clock


async def _add(keys: SshKeys, who: Principal, key: str = "laptop") -> Any:
    return await keys.add_own(who, parse_public_key(key_line(key)), key)


@pytest.mark.parametrize(
    ("roles", "highest"),
    [
        ((), "viewer"),
        (("root", "Admin"), "viewer"),
        (("viewer", "operator"), "operator"),
        (("operator", "admin", "viewer"), "admin"),
    ],
)
def test_the_highest_role(roles: tuple[str, ...], highest: str) -> None:
    assert highest_role(roles) == highest


def test_the_lower_role() -> None:
    assert [lower_role(one, "operator") for one in ("viewer", "operator", "admin")] == [
        "viewer",
        "operator",
        "operator",
    ]


@pytest.mark.parametrize(
    ("principal", "ordinary"),
    [
        (_person(), True),
        (_person("sharekeeper"), True),
        (_person(scopes=frozenset({"*"})), True),
        (_person(scopes=frozenset({"*", "read"})), True),
        (_person(link=_person("share:x:y")), True),
        (_person("anonymous"), False),
        (_person(""), False),
        (_person("share:x:y"), False),
        (_person("apikey:x"), False),
        (_person("link", link=_person("link")), False),
        (_person(tunnel_share=True), False),
        (_person(admin_session_scope="s1"), False),
        (_person(scopes=frozenset({"read"})), False),
    ],
)
def test_who_signed_in_as_themselves(principal: Principal, ordinary: bool) -> None:
    assert is_ordinary_sign_in(principal) is ordinary


async def test_whoever_did_not_sign_in_as_themselves_changes_nothing() -> None:
    keys, clock = _keys()
    added = await _add(keys, _person())
    clock.now += 100
    await keys.signed_in(_person("alice", "admin", scopes=frozenset({"read"})))
    assert (await keys.look_up(added.fingerprint))[0] == added


async def test_a_sign_in_is_written_down_once_a_minute_and_a_new_role_at_once() -> None:
    keys, clock = _keys()
    await _add(keys, _person())

    async def seen(role: str) -> tuple[str, float]:
        await keys.signed_in(_person("alice", role))
        (record,) = await keys.list_for(_person())
        return record.role, record.last_seen_at

    clock.now = 2000
    assert await seen("operator") == ("operator", 2000)
    clock.now = 2059.9
    assert await seen("operator") == ("operator", 2000)
    assert await seen("viewer") == ("viewer", 2059.9)
    clock.now = 2119.8
    assert await seen("viewer") == ("viewer", 2059.9)
    clock.now = 2119.9
    assert await seen("viewer") == ("viewer", 2119.9)


async def test_who_signed_in_is_remembered_for_so_many_people_only(monkeypatch: pytest.MonkeyPatch) -> None:
    keys, clock = _keys()
    monkeypatch.setattr(ssh_keys, "_SEEN_MAX", 2)
    for subject in ("alice", "bob", "alice", "carol"):
        clock.now += 60
        await keys.signed_in(_person(subject))
    # The one who has not come for longest is forgotten.
    assert [subject for _tenant, subject in keys._seen] == ["alice", "carol"]
    assert ssh_keys._SEEN_MAX == 2


async def test_two_requests_at_once_do_not_both_fit(monkeypatch: pytest.MonkeyPatch) -> None:
    keys, _clock = _keys()
    monkeypatch.setattr(ssh_keys, "MAX_KEYS_PER_SUBJECT", 3)
    results = await asyncio.gather(
        *(_add(keys, _person(), f"key{number}") for number in range(10)), return_exceptions=True
    )
    assert sum(isinstance(result, TooManySshKeysError) for result in results) == 7
    assert len(await keys.list_for(_person(), as_admin=True)) == 3


async def test_what_fails_half_way_changes_nothing(monkeypatch: pytest.MonkeyPatch) -> None:
    keys, clock = _keys()
    added = await _add(keys, _person())
    from provide.uterm.control.plane.memory import ssh_key_store

    async def fails(*_args: Any) -> bool:
        raise RuntimeError("disk")

    monkeypatch.setattr(ssh_key_store.MemorySshKeyStore, "update_ssh_key", fails)
    clock.now += 1
    with pytest.raises(RuntimeError):
        await keys.signed_in(_person("alice", "viewer"))
    monkeypatch.undo()
    assert (await keys.look_up(added.fingerprint))[0] == added
    # Nor is it taken for done.
    await keys.signed_in(_person("alice", "viewer"))
    assert (await keys.list_for(_person(), as_admin=True))[0].role == "viewer"


async def test_only_what_opens_something_counts_as_use() -> None:
    keys, clock = _keys(max_idle_days=2)
    await _add(keys, _person())
    clock.now += 1
    record, refused = await keys.look_up(fingerprint("laptop"), use=True)
    assert record is not None and (record.last_used_at, refused) == (clock.now, None)
    used = clock.now
    clock.now += 2 * DAY
    record, refused = await keys.look_up(fingerprint("laptop"), use=True)
    assert record is not None and (record.last_used_at, refused) == (used, "idle_key")
    assert await keys.look_up(fingerprint("none"), use=True) == (None, "unknown_key")


async def test_many_keys_are_looked_up_at_once() -> None:
    keys, _clock = _keys()
    added = await _add(keys, _person())
    assert await keys.look_up_all({added.fingerprint, "SHA256:none"}) == {
        added.fingerprint: added,
        "SHA256:none": None,
    }


async def test_the_default_listing_is_personal() -> None:
    keys, _clock = _keys()
    await _add(keys, _person("alice"), "key1")
    await _add(keys, _person("bob"), "key2")
    assert [item.subject_id for item in await keys.list_for(_person("alice"))] == ["alice"]
