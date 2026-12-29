#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A sealed audit record cannot carry anything its hash does not cover."""

from __future__ import annotations

import json
from typing import TYPE_CHECKING

import pytest

from provide.uterm.server.audit_chain import AuditChain, verify_audit_log, verify_records

if TYPE_CHECKING:
    from pathlib import Path


def _log(tmp_path: Path) -> Path:
    path = tmp_path / "audit.log"
    chain = AuditChain(path, clock=lambda: 1.0, mono=lambda: 1)
    chain.append("session_create", principal="ada", detail={"n": 1, "list": [{"k": 1}, {"k": 2}]})
    chain.append("session_delete", principal="bob")
    return path


def test_the_same_key_in_sibling_objects_is_not_a_duplicate(tmp_path: Path) -> None:
    assert verify_audit_log(_log(tmp_path)).ok is True


def test_an_unknown_field_is_malformed(tmp_path: Path) -> None:
    records = [json.loads(line) for line in _log(tmp_path).read_text(encoding="utf-8").splitlines()]
    records[1]["approved_by"] = "root"
    result = verify_records(records)
    assert (result.ok, result.count, result.first_bad_seq, result.reason) == (False, 2, 2, "malformed record")


@pytest.mark.parametrize(("seq", "named"), [("2", None), (2.0, None), (None, None), (True, None)])
def test_a_sequence_number_that_is_no_whole_number_is_malformed(tmp_path: Path, seq: object, named: int | None) -> None:
    records = [json.loads(line) for line in _log(tmp_path).read_text(encoding="utf-8").splitlines()]
    records[1]["seq"] = seq
    result = verify_records(records)
    assert (result.ok, result.count, result.first_bad_seq, result.reason) == (False, 2, named, "malformed record")


@pytest.mark.parametrize(
    ("old", "new"),
    [
        ('"principal":"ada"', '"principal":"root","principal":"ada"'),
        ('"principal":"ada"', '"princip\\u0061l":"root","principal":"ada"'),
        ('"n":1', '"n":99,"n":1'),
        ('{"k":2}', '{"k":0,"k":2}'),
    ],
    ids=["a field", "a field spelled with an escape", "in detail", "inside a list in detail"],
)
def test_a_repeated_key_is_named_by_its_line(tmp_path: Path, old: str, new: str) -> None:
    path = _log(tmp_path)
    text = path.read_text(encoding="utf-8")
    path.write_text("\n" + text.replace(old, new, 1), encoding="utf-8")
    result = verify_audit_log(path)
    assert result.ok is False
    assert result.count == 0
    assert result.first_bad_seq == 2
    assert result.reason == "duplicate field on line 2"
