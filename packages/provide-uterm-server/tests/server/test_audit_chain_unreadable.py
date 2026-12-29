#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whatever is in the audit log, verifying it gives a verdict and never raises.

The log is what a tamperer writes to. One byte that made the verifier raise
would turn "this was altered" into a stack trace, and at startup into a chain
that is never checked.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from provide.uterm.server.audit_chain import (
    MAX_RECORD_DEPTH,
    AuditChain,
    compute_record_hash,
    verify_audit_log,
    verify_records,
)


def _log(tmp_path: Path, **detail: Any) -> Path:
    path = tmp_path / "audit.log"
    chain = AuditChain(path)
    chain.append("session.create", principal="ada")
    chain.append("session.delete", principal="bob", detail=detail)
    return path


def _nested(depth: int) -> Any:
    value: Any = 0
    for _ in range(depth):
        value = [value]
    return value


@pytest.mark.parametrize(
    "principal",
    [
        pytest.param(b"b\xffb", id="not UTF-8"),
        pytest.param(b"\xed\xa0\x80", id="a surrogate as UTF-8"),
        pytest.param(rb"\ud800", id="an escaped lone surrogate"),
        pytest.param(b'","x":' + b"[" * 200_000 + b"]" * 200_000 + b',"y":"', id="very deep"),
        pytest.param(b'","x":' + b"1" * 5_000 + b',"y":"', id="a number too long to convert"),
    ],
)
def test_a_line_that_is_no_record_is_reported(tmp_path: Path, principal: bytes) -> None:
    path = _log(tmp_path)
    path.write_bytes(path.read_bytes().replace(b"bob", principal))
    result = verify_audit_log(path)
    assert (result.ok, result.count, result.first_bad_seq, result.reason) == (False, 1, 2, "unparseable line 2")


def test_the_nesting_limit(tmp_path: Path) -> None:
    # The record and its detail are two of the levels.
    path = _log(tmp_path, n=_nested(MAX_RECORD_DEPTH - 2))
    assert verify_audit_log(path).ok
    path.write_bytes(path.read_bytes().replace(b"[", b"[[", 1).replace(b"]", b"]]", 1))
    assert verify_audit_log(path).reason == "unparseable line 2"


@pytest.mark.parametrize("number", ["NaN", "Infinity", "-Infinity", "1e999"])
def test_a_number_json_does_not_have_is_no_part_of_a_record(tmp_path: Path, number: str) -> None:
    path = _log(tmp_path, n=1)
    first, second = path.read_text().splitlines()
    record = json.loads(second)
    record["detail"]["n"] = float(number)
    del record["record_hash"]
    # Sealed as a verifier that takes such a number would seal it.
    payload = json.dumps(record, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    record["record_hash"] = compute_record_hash(payload)
    sealed = second.replace('"n":1', f'"n":{number}').replace(json.loads(second)["record_hash"], record["record_hash"])
    path.write_text(f"{first}\n{sealed}\n")
    assert verify_audit_log(path).reason == "unparseable line 2"
    assert verify_records([json.loads(first), record]).reason == "malformed record"


def test_a_record_that_cannot_be_hashed_is_malformed(tmp_path: Path) -> None:
    record = AuditChain(tmp_path / "audit.log").append("session.create").to_dict()
    result = verify_records([{**record, "principal": "\ud800"}])
    assert (result.ok, result.count, result.first_bad_seq, result.reason) == (False, 1, 1, "malformed record")
