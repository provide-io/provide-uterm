#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Whatever is audited, the log that comes of it verifies and names the event."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from provide.uterm.server.audit_chain import MAX_RECORD_DEPTH, AuditChain, verify_audit_log


def _nested(depth: int) -> dict[str, Any]:
    """A detail that nests *depth* deep, itself included."""
    value: Any = 0
    for _ in range(depth - 1):
        value = [value]
    return {"n": value}


def _written(tmp_path: Path, **event: Any) -> dict[str, Any]:
    """The record that is written of *event*, with one before and one after it."""
    path = tmp_path / "audit.log"
    chain = AuditChain(path)
    chain.append("before")
    returned = chain.append("event", **event)
    chain.append("after")
    result = verify_audit_log(path)
    assert (result.ok, result.reason, result.count) == (True, None, 3)
    line: dict[str, Any] = json.loads(path.read_text(encoding="utf-8").splitlines()[1])
    assert line == returned.to_dict()
    return line


@pytest.mark.parametrize(
    ("detail", "text"),
    [
        (_nested(MAX_RECORD_DEPTH), '{"n":' + "[" * 63 + "0" + "]" * 63 + "}"),
        ({"é": float("nan")}, '{"\\u00e9":NaN}'),
        ({"n": float("inf")}, '{"n":Infinity}'),
        # Both would be written as "1".
        ({1: "a", "1": "b"}, '{"1":"a","1":"b"}'),
        ({(1, 2): "a"}, "it has no JSON form"),
    ],
    ids=["too deep", "nan", "infinity", "one name twice", "a name that is none"],
)
def test_a_detail_that_cannot_be_read_back_is_written_as_text(
    tmp_path: Path, detail: dict[str, Any], text: str
) -> None:
    assert _written(tmp_path, detail=detail)["detail"] == {"unrepresentable": text}


def test_a_detail_without_an_end(tmp_path: Path) -> None:
    detail: dict[str, Any] = {}
    detail["n"] = detail
    assert _written(tmp_path, detail=detail)["detail"] == {"unrepresentable": "it has no JSON form"}


def test_a_detail_as_deep_as_a_record_may_be(tmp_path: Path) -> None:
    detail = _nested(MAX_RECORD_DEPTH - 1)
    assert _written(tmp_path, detail=detail)["detail"] == detail


def test_a_lone_surrogate_is_replaced(tmp_path: Path) -> None:
    lone = "a\ud800b"
    record = _written(tmp_path, principal=lone, session_id=lone, source_ip=lone, detail={lone: [lone, "\U0001f600"]})
    assert {record[name] for name in ("principal", "session_id", "source_ip")} == {"a\ufffdb"}
    assert record["detail"] == {"a\ufffdb": ["a\ufffdb", "\U0001f600"]}


def test_names_that_are_numbers(tmp_path: Path) -> None:
    """As numbers they sort 2, 10; as the text they are written as, 10, 2."""
    assert _written(tmp_path, detail={2: "a", 10: "b"})["detail"] == {"2": "a", "10": "b"}
