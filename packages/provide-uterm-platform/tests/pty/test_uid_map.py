#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
import os
import pwd

import pytest

from provide.uterm.pty.uid_map import ResolvedUser, UidMap, UidMapError


def _current() -> pwd.struct_passwd:
    return pwd.getpwuid(os.getuid())


def test_default_resolves_current_user() -> None:
    pw = _current()
    result = UidMap().resolve(pw.pw_name)
    assert result.uid == pw.pw_uid
    assert result.gid == pw.pw_gid
    assert result.name == pw.pw_name
    assert result.home == pw.pw_dir
    assert result.shell == pw.pw_shell


def test_unknown_username_raises() -> None:
    with pytest.raises(UidMapError, match="no such OS user"):
        UidMap().resolve("__no_such_user_xyzzy__")


def test_run_as_uid_override() -> None:
    pw = _current()
    result = UidMap().resolve("anything", run_as_uid=pw.pw_uid)
    assert result.uid == pw.pw_uid


def test_run_as_uid_with_explicit_gid() -> None:
    pw = _current()
    result = UidMap(allow_root=True).resolve("anything", run_as_uid=pw.pw_uid, run_as_gid=0)
    assert result.uid == pw.pw_uid
    assert result.gid == 0


def test_run_as_name_override() -> None:
    pw = _current()
    result = UidMap().resolve("anything", run_as=pw.pw_name)
    assert result.uid == pw.pw_uid
    assert result.name == pw.pw_name


def test_run_as_numeric_string() -> None:
    pw = _current()
    result = UidMap().resolve("anything", run_as=str(pw.pw_uid))
    assert result.uid == pw.pw_uid


def test_run_as_uid_colon_gid() -> None:
    pw = _current()
    spec = f"{pw.pw_uid}:{pw.pw_gid}"
    result = UidMap().resolve("anything", run_as=spec)
    assert result.uid == pw.pw_uid
    assert result.gid == pw.pw_gid


def test_run_as_unknown_name_raises() -> None:
    with pytest.raises(UidMapError, match="no such OS user"):
        UidMap().resolve("anything", run_as="__no_such_user_xyzzy__")


def test_table_entry_by_name() -> None:
    pw = _current()
    table = {"appuser": pw.pw_name}
    result = UidMap(table).resolve("appuser")
    assert result.uid == pw.pw_uid


def test_table_numeric_uid() -> None:
    pw = _current()
    table = {"appuser": str(pw.pw_uid)}
    result = UidMap(table).resolve("appuser")
    assert result.uid == pw.pw_uid


def test_table_uid_colon_gid() -> None:
    pw = _current()
    table = {"appuser": f"{pw.pw_uid}:{pw.pw_gid}"}
    result = UidMap(table).resolve("appuser")
    assert result.uid == pw.pw_uid
    assert result.gid == pw.pw_gid


def test_table_wildcard_fallback() -> None:
    pw = _current()
    table = {"*": pw.pw_name}
    result = UidMap(table).resolve("anyone")
    assert result.uid == pw.pw_uid


def test_run_as_takes_priority_over_table() -> None:
    pw = _current()
    table = {"appuser": "root"}  # would fail unless we're root
    result = UidMap(table).resolve("appuser", run_as_uid=pw.pw_uid)
    assert result.uid == pw.pw_uid


def test_resolved_user_is_dataclass() -> None:
    pw = _current()
    result = UidMap().resolve(pw.pw_name)
    assert isinstance(result, ResolvedUser)


def test_invalid_spec_format_raises() -> None:
    with pytest.raises(UidMapError, match="no such OS user"):
        UidMap().resolve("anything", run_as="__no_such__")


def test_uid_colon_gid_non_numeric_raises() -> None:
    with pytest.raises(ValueError):
        UidMap().resolve("anything", run_as="notanint:notanint")


def test_resolve_validates_username() -> None:
    """resolve() must reject usernames with null bytes before touching pwd."""
    with pytest.raises(ValueError, match="null byte"):
        UidMap().resolve("ali\x00ce")


def test_resolve_empty_username_with_run_as_uid() -> None:
    """resolve() with empty username skips username validation and uses run_as_uid."""
    pw = _current()
    result = UidMap().resolve("", run_as_uid=pw.pw_uid)
    assert result.uid == pw.pw_uid


def test_from_uid_unknown_uid_returns_synthetic_user() -> None:
    """_from_uid() returns a synthetic ResolvedUser for an unknown UID."""
    result = UidMap().resolve("", run_as_uid=999999999)
    assert result.uid == 999999999
    assert result.home == "/"
    assert result.shell == "/bin/sh"
    assert result.name == "999999999"


def test_resolve_rejects_root_spec_by_default() -> None:
    with pytest.raises(UidMapError, match="privileged"):
        UidMap().resolve("anything", run_as="0:0")


def test_resolve_rejects_root_name_by_default() -> None:
    # "root" is almost always UID 0
    with pytest.raises(UidMapError, match="privileged"):
        UidMap().resolve("anything", run_as="root")


def test_resolve_rejects_root_uid_by_default() -> None:
    with pytest.raises(UidMapError, match="privileged"):
        UidMap().resolve("anything", run_as_uid=0)


def test_resolve_permits_root_if_explicitly_allowed() -> None:
    # This test defines the "explicitly permitted" API we want to implement
    result = UidMap(allow_root=True).resolve("anything", run_as="0:0")
    assert result.uid == 0
    assert result.gid == 0


@pytest.mark.parametrize("value", [2**32 - 1, 2**32, 2**64, -1, True, "1000", 1000.0])
def test_an_id_outside_the_kernel_range_is_refused(value: object) -> None:
    """2**32-1 is ``(uid_t)-1``, which the set*id calls read as "leave it alone"."""
    for mapper in (UidMap(), UidMap(allow_root=True)):
        with pytest.raises(UidMapError, match="uid must be an integer from 0 to 4294967294"):
            mapper.resolve("", run_as_uid=value)  # type: ignore[arg-type]
        with pytest.raises(UidMapError, match="gid must be an integer from 0 to 4294967294"):
            mapper.resolve("", run_as_uid=1000, run_as_gid=value)  # type: ignore[arg-type]


@pytest.mark.parametrize("spec", ["4294967295", "4294967295:1000", "1000:4294967295", "-1"])
def test_a_spec_outside_the_kernel_range_is_refused(spec: str) -> None:
    with pytest.raises(UidMapError, match="must be an integer from 0 to 4294967294"):
        UidMap().resolve("", run_as=spec)


def test_the_largest_id_is_accepted() -> None:
    result = UidMap().resolve("", run_as_uid=2**32 - 2)
    assert (result.uid, result.gid) == (2**32 - 2, 2**32 - 2)


@pytest.mark.parametrize("request_", [{"run_as_uid": 11}, {"run_as": "11"}, {"run_as": 11}])
def test_an_explicit_uid_whose_primary_group_is_root_is_refused(
    monkeypatch: pytest.MonkeyPatch, request_: dict[str, object]
) -> None:
    entry = pwd.struct_passwd(("operator", "x", 11, 0, "", "/root", "/sbin/nologin"))
    monkeypatch.setattr(pwd, "getpwuid", lambda _uid: entry)
    with pytest.raises(UidMapError, match="privileged 11:0"):
        UidMap().resolve("", **request_)  # type: ignore[arg-type]
    # Naming an ordinary group is what makes it acceptable.
    assert UidMap().resolve("", run_as_gid=100, **request_).gid == 100  # type: ignore[arg-type]


def test_an_integer_run_as_is_a_uid() -> None:
    assert UidMap().resolve("", run_as=os.getuid() or 1).uid == (os.getuid() or 1)
    with pytest.raises(UidMapError, match="privileged"):
        UidMap().resolve("", run_as=0)
