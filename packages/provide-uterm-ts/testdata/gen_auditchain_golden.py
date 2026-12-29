#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the tamper-evident audit chain.

An audit log is the record of who did what, so the only thing that makes it
worth keeping is that it can be shown not to have been edited. Each record
hashes its own contents together with the hash of the one before it, so any
change anywhere breaks every link after it.

What the verifier has to catch, and what this records:

* **A record altered.** Its own hash no longer matches its contents.
* **A record removed, inserted or reordered.** The sequence stops being
  contiguous, or a link no longer points at the record before it.
* **The end cut off.** Nothing inside the log can show this — the shortened
  chain is perfectly valid — so the caller supplies the head it expects, and
  a log that ends anywhere else is a log that was rolled back.
* **Something added beside what was hashed.** The hash covers the known fields,
  so an unknown field, or a known one written twice (at any depth), would sit in
  a sealed record without breaking it. Both are refused. A repeated field only
  exists in the text, so ``lines`` holds logs as raw text for the file verifier.

* **A line that is no record.** Bytes that are not UTF-8, a lone surrogate, a
  number that is not finite (``NaN``, ``1e999``), or nesting past
  ``max_record_depth`` (the record itself is 1) are a verdict, never an error: ``unreadable`` holds such logs as the hex of their bytes.

* **A log checked at startup.** ``startup`` is a log (``lines``; null when there
  is no file) against the ``head`` remembered from the last run, and the reason
  for the alarm it raises, if any. A head of sequence 0 is what a server that
  wrote no record leaves behind, and says nothing. The head is persisted after
  its record is written, so after a crash the log goes on past it: that is no
  alarm, and is ``ahead``, the number of records it does not vouch for. The log
  has to go through the head, whole and unaltered, in any case.

* **A cut inside a character.** ``torn_bytes`` is ``torn`` with the log as the
  hex of its bytes: a write that stopped half way leaves half a character at the
  very end and nowhere else, so a last line with any other byte that is no UTF-8
  is no torn record. It stays, and the alarm is raised.

* **A name without its tenant.** A record says of which tenant its person and
  its session are, ``null`` for none, and is no record without saying it.

* **What is written verifies.** ``written`` is one event on an empty log, its
  strings and its ``detail`` as JSON text, and the ``line`` it becomes, in any order of its fields. A lone
  surrogate is replaced by U+FFFD. A detail that a verifier could not read back
  is written as its text, compact and in ASCII.

The hash is over a canonical serialisation with the keys sorted and no
whitespace, so two runtimes hashing the same record agree byte for byte.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_auditchain_golden.py
"""

from __future__ import annotations

import asyncio
import copy
import json
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from provide.uterm.server import audit_chain
from provide.uterm.server.app import factory_components
from provide.uterm.server.app.factory_components import resume_audit_chain
from provide.uterm.server.audit import configure_audit_chain

OUT = Path(__file__).resolve().parent / "auditchain_golden.json"


def _chain(count: int) -> list[dict[str, Any]]:
    """A valid chain of `count` records, built the way the reference builds one."""
    records: list[dict[str, Any]] = []
    prev = audit_chain.GENESIS_HASH
    for index in range(count):
        fields = {
            "seq": index + 1,
            # Fixed instants, so the corpus is the same on every run.
            "ts": 1_700_000_000.0 + index,
            "mono_ns": 1_000 * (index + 1),
            "action": ["session_create", "hijack_begin", "session_delete"][index % 3],
            # One principal outside ASCII, because the canonical form leaves
            # such characters as themselves and a serialiser that escaped them
            # would hash differently.
            "principal": ["ada", "bob", "ådæ ☃"][index % 3],
            # The first is of a tenant in a session of another, the second of none.
            "tenant_id": ["acme", None, "globex"][index % 3],
            "session_id": f"sess-{index + 1}",
            "session_tenant_id": ["globex", "acme", None][index % 3],
            "source_ip": "203.0.113.7",
            "detail": {"note": f"record {index + 1} — ☃", "n": index},
            "prev_hash": prev,
        }
        payload = audit_chain._canonical_payload(**fields)
        record = {**fields, "record_hash": audit_chain.compute_record_hash(payload)}
        records.append(record)
        prev = record["record_hash"]
    return records


def _result(value: Any) -> dict[str, Any]:
    return {
        "ok": value.ok,
        "count": value.count,
        "head_seq": value.head_seq,
        "head_hash": value.head_hash,
        "first_bad_seq": value.first_bad_seq,
        "reason": value.reason,
    }


def _tampered() -> list[tuple[str, list[dict[str, Any]]]]:
    """Every way a chain can be broken, applied to a good one."""
    cases: list[tuple[str, list[dict[str, Any]]]] = []

    altered = copy.deepcopy(_chain(3))
    altered[1]["action"] = "something_else"
    cases.append(("a record altered", altered))

    detail = copy.deepcopy(_chain(3))
    detail[1]["detail"]["note"] = "edited"
    cases.append(("a detail altered", detail))

    removed = copy.deepcopy(_chain(3))
    del removed[1]
    cases.append(("a record removed", removed))

    reordered = copy.deepcopy(_chain(3))
    reordered[1], reordered[2] = reordered[2], reordered[1]
    cases.append(("two records swapped", reordered))

    duplicated = copy.deepcopy(_chain(3))
    duplicated.insert(2, copy.deepcopy(duplicated[1]))
    cases.append(("a record repeated", duplicated))

    relinked = copy.deepcopy(_chain(3))
    relinked[2]["prev_hash"] = audit_chain.GENESIS_HASH
    cases.append(("a link pointed elsewhere", relinked))

    rehashed = copy.deepcopy(_chain(3))
    rehashed[1]["record_hash"] = "0" * 64
    cases.append(("a hash replaced", rehashed))

    front = copy.deepcopy(_chain(3))
    del front[0]
    cases.append(("the beginning cut off", front))

    genesis = copy.deepcopy(_chain(3))
    genesis[0]["prev_hash"] = "f" * 64
    cases.append(("the first record unlinked", genesis))

    tenant = copy.deepcopy(_chain(3))
    tenant[0]["tenant_id"] = "globex"
    cases.append(("somebody of another tenant", tenant))

    session_tenant = copy.deepcopy(_chain(3))
    session_tenant[1]["session_tenant_id"] = None
    cases.append(("a session of no tenant", session_tenant))

    for field in ("tenant_id", "session_tenant_id"):
        untold = copy.deepcopy(_chain(3))
        del untold[2][field]
        cases.append((f"no {field}", untold))

    missing = copy.deepcopy(_chain(2))
    del missing[1]["principal"]
    cases.append(("a field missing", missing))

    seq_text = copy.deepcopy(_chain(2))
    seq_text[1]["seq"] = "2"
    cases.append(("a sequence given as text", seq_text))

    seq_bool = copy.deepcopy(_chain(2))
    seq_bool[1]["seq"] = True
    cases.append(("a sequence given as a boolean", seq_bool))

    gap = copy.deepcopy(_chain(3))
    gap[2]["seq"] = 99
    cases.append(("a gap in the sequence", gap))

    unknown = copy.deepcopy(_chain(2))
    unknown[0]["approved_by"] = "root"
    cases.append(("a field nobody hashed", unknown))

    return cases


def _raw_logs() -> list[tuple[str, str]]:
    """Whole logs as text: what a parsed record can no longer show."""
    first, second = (json.dumps(record, separators=(",", ":"), ensure_ascii=False) for record in _chain(2))

    def edited(old: str, new: str) -> str:
        assert first.count(old) == 1, old
        return f"{first.replace(old, new)}\n{second}\n"

    return [
        ("a good log", f"{first}\n{second}\n"),
        ("blank lines", f"\n{first}\n  \n{second}\n\n"),
        ("a line that is not JSON", f"{first}\n\n{{not json}}\n"),
        ("a field nobody hashed", edited('"principal":', '"approved_by":"root","principal":')),
        ("a field written twice", edited('"principal":', '"principal":"root","principal":')),
        ("a field written twice with one value", edited('"principal":', '"principal":"ada","principal":')),
        ("a field written twice, once escaped", edited('"principal":', '"princip\\u0061l":"root","principal":')),
        ("a detail written twice", edited('"n":0', '"n":99,"n":0')),
        ("the detail itself written twice", edited('"detail":', '"detail":{},"detail":')),
        ("a hash written twice", edited('"record_hash":', '"record_hash":"0","record_hash":')),
        ("written twice inside a list", edited('"n":0', '"n":[{"k":1,"k":1}]')),
        ("one key in two objects", edited('"n":0', '"n":[{"k":1},{"k":1}]')),
        ("written twice on a later line", f"\n{first}\n" + second.replace('"n":1', '"n":0,"n":1') + "\n"),
        # The whole file is read before any link is checked.
        (
            "a broken record before a repeated field",
            first.replace('"ada"', '"root"') + "\n" + second.replace('"n":1', '"n":0,"n":1') + "\n",
        ),
    ]


def _nested(depth: int) -> str:
    """A sealed one-record log whose record nests *depth* deep, itself included."""
    value: Any = 0
    for _ in range(depth - 2):
        value = [value]
    fields = {key: item for key, item in _chain(1)[0].items() if key != "record_hash"}
    fields["detail"] = {"n": value}
    sealed = {**fields, "record_hash": audit_chain.compute_record_hash(audit_chain._canonical_payload(**fields))}
    return json.dumps(sealed, separators=(",", ":"), ensure_ascii=False) + "\n"


def _with_number(number: str) -> bytes:
    """A one-record log with *number* in it, sealed as a parser that takes it would."""
    fields = {key: item for key, item in _chain(1)[0].items() if key != "record_hash"}
    fields["detail"] = {"n": float(number)}
    payload = json.dumps(fields, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    sealed = {**fields, "detail": {"n": 0}, "record_hash": audit_chain.compute_record_hash(payload)}
    line = json.dumps(sealed, separators=(",", ":"), ensure_ascii=False)
    return line.replace('{"n":0}', f'{{"n":{number}}}').encode() + b"\n"


def _unreadable_logs() -> list[tuple[str, bytes]]:
    first, second = (json.dumps(r, separators=(",", ":"), ensure_ascii=False).encode() for r in _chain(2))

    def edited(new: bytes) -> bytes:
        return first + b"\n" + second.replace(b'"bob"', b'"' + new + b'"') + b"\n"

    return [
        ("a byte that is not UTF-8", edited(b"b\xffb")),
        ("a surrogate encoded as UTF-8", edited(b"b\xed\xa0\x80b")),
        ("a character cut short at the end", first + b"\n\xe2\x98"),
        ("a line of nothing but a bad byte", first + b"\n\xff\n" + second + b"\n"),
        ("an escaped lone surrogate", edited(rb"b\ud800b")),
        ("an escaped low surrogate first", edited(rb"\udc00\ud800")),
        ("a field named by a lone surrogate", first + b"\n" + second.replace(b'"n"', rb'"\udfff"') + b"\n"),
        ("a surrogate pair is a character", edited(rb"\ud83d\ude00")),
        ("a repeated field and a lone surrogate", edited(rb"\ud800").replace(b'"n":1', b'"n":0,"n":1')),
        ("nested as deep as allowed", _nested(audit_chain.MAX_RECORD_DEPTH).encode()),
        ("a number that is finite", _with_number("1.5")),
        *((f"the number {number}", _with_number(number)) for number in ("NaN", "Infinity", "-Infinity", "1e999")),
        ("nested one deeper", _nested(audit_chain.MAX_RECORD_DEPTH + 1).encode()),
    ]


def _verify_bytes(data: bytes) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "audit.log"
        path.write_bytes(data)
        return _result(audit_chain.verify_audit_log(path))


def _verify_text(text: str) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "audit.log"
        path.write_text(text, encoding="utf-8")
        return _result(audit_chain.verify_audit_log(path))


# (name, principal, detail), the last two as JSON text.
WRITTEN: list[tuple[str, str, str]] = [
    ("a plain detail", '"ada"', '{"b":1,"a":[true,null,1.5,"\u00e9\u2603"]}'),
    ("no detail", '"ada"', "{}"),
    ("a lone surrogate in a name", r'"a\ud800b"', "{}"),
    ("lone surrogates in a detail", '"ada"', r'{"\udfff":["\ud800\ud800","\ud83d\ude00"]}'),
    ("a detail as deep as it may be", '"ada"', '{"\u00e9":' + "[" * 62 + "0" + "]" * 62 + "}"),
    ("a detail one deeper", '"ada"', '{"\u00e9":' + "[" * 63 + "0" + "]" * 63 + "}"),
    ("a detail far deeper", '"ada"', '{"a":' + "[" * 200 + '"\u2603"' + "]" * 200 + "}"),
]
#: ``(name, tenant_id, session_tenant_id)`` of one more event each, by ada and without a detail.
WRITTEN_OF: list[tuple[str, str | None, str | None]] = [
    ("somebody of a tenant", "acme", None),
    ("a session of a tenant", None, "globex"),
    ("both of one", "acme", "acme"),
]


def _written_case(
    name: str, principal: str, detail: str, tenant_id: str | None = None, session_tenant_id: str | None = None
) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "audit.log"
        chain = audit_chain.AuditChain(path, clock=lambda: 1_700_000_000.5, mono=lambda: 1000)
        chain.append(
            "session.bulk_delete",
            principal=json.loads(principal),
            tenant_id=tenant_id,
            session_tenant_id=session_tenant_id,
            detail=json.loads(detail),
        )
        assert audit_chain.verify_audit_log(path).ok
        return {
            "name": name,
            "ts": 1_700_000_000.5,
            "mono_ns": 1000,
            "action": "session.bulk_delete",
            "principal_json": principal,
            "tenant_id": tenant_id,
            "session_tenant_id": session_tenant_id,
            "detail_json": detail,
            "line": path.read_text(encoding="utf-8"),
        }


def _torn_logs() -> list[tuple[str, str, tuple[int, str] | None]]:
    records = _chain(3)
    lines = [json.dumps(record, separators=(",", ":"), ensure_ascii=False) + "\n" for record in records]
    heads = [(record["seq"], record["record_hash"]) for record in records]
    before, last = "".join(lines[:2]), lines[2]
    half = last[:90]
    return [
        ("half a record", before + half, heads[1]),
        ("half a record, an older head", before + half, heads[0]),
        ("half a record, no head", before + half, None),
        ("a record without its last brace", before + last[:-2], heads[1]),
        ("a single character", before + "{", heads[1]),
        ("a part of the sequence number's name", before + last[:4], heads[1]),
        ("half of the first record", lines[0][:90], None),
        ("a record without its line end", before + last[:-1], heads[2]),
        ("half a record that was once whole", before + half, heads[2]),
        ("half of the first record, which was once whole", lines[0][:90], heads[0]),
        ("half a record behind an altered one", before.replace('"ada"', '"eve"') + half, heads[1]),
        ("half a record behind a record that is missing", lines[0] + half, heads[0]),
        ("a whole record, altered, without its line end", before + last.replace('"n":2', '"n":3')[:-1], heads[1]),
        ("half a record with a line end", before + half + "\n", heads[1]),
        ("half a record and another behind it", before + half + lines[0], heads[1]),
        ("no part of a record", before + "\0" * 90, heads[1]),
        ("the beginning of another object", before + '{"seq":3,"approved', heads[1]),
        ("nothing but the beginning of another object", '{"sequence', None),
    ]


def _torn_bytes() -> list[tuple[str, bytes, tuple[int, str] | None]]:
    lines = [(json.dumps(r, separators=(",", ":"), ensure_ascii=False) + "\n").encode() for r in _chain(3)]
    head = (2, _chain(2)[1]["record_hash"])
    before, last = b"".join(lines[:2]), lines[2]
    inside = last.index("☃".encode())
    return [
        ("a cut behind the first byte of a character", before + last[: inside + 1], head),
        ("a cut before the last byte of a character", before + last[: inside + 2], head),
        ("half a character and more behind it", before + last[: inside + 1] + last[inside + 3 : -9], head),
        ("a byte that begins no character, at the end", before + last[:inside] + b"\xff", head),
        ("a byte that goes on with no character, at the end", before + last[:inside] + b"\x83", head),
        ("half a surrogate, at the end", before + last[:inside] + b"\xed\xa0", head),
        ("a whole record with a byte that is no text", before + last[:inside] + b"\xff" + last[inside + 3 : -1], head),
    ]


async def _startup_case(
    name: str, log: int | list[dict[str, Any]] | None, head: tuple[int, str] | None
) -> dict[str, Any]:
    records = _chain(log) if isinstance(log, int) else log
    text = None if records is None else "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in records)
    row = await _start(text, head)
    return {name: value for name, value in {"name": name, **row}.items() if name not in {"cut", "log"}}


async def _start_bytes(data: bytes, head: tuple[int, str] | None) -> dict[str, Any]:
    row = await _start(data.decode("latin-1"), head, encoding="latin-1")
    return {"lines_hex": data.hex(), "log_hex": row.pop("log").encode("latin-1").hex()} | {
        name: value for name, value in row.items() if name not in {"lines", "ahead"}
    }


async def _start(text: str | None, head: tuple[int, str] | None, encoding: str = "utf-8") -> dict[str, Any]:
    events: dict[str, dict[str, Any]] = {}

    def record(action: str, *, detail: dict[str, Any]) -> None:
        events[action] = detail

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "audit.log"
        if text is not None:
            path.write_text(text, encoding=encoding)
        config: Any = SimpleNamespace(audit=SimpleNamespace(chain_file=path))
        engine: Any = mock.Mock(get_audit_head=mock.AsyncMock(return_value=head), set_audit_head=mock.AsyncMock())
        try:
            with mock.patch.object(factory_components, "logger") as logger:
                resumed = await resume_audit_chain(config, engine, audit_event=record)
        finally:
            configure_audit_chain(None)
        log = path.read_text(encoding=encoding) if text is not None else None
    ahead = [c.args for c in logger.warning.call_args_list if c.args[0].startswith("audit_chain_ahead_of_checkpoint")]
    return {
        "lines": text,
        "head": None if head is None else list(head),
        "alarm": events.get("audit.chain_integrity_alarm", {}).get("reason"),
        "ahead": sum(last - kept for _, kept, last in ahead),
        "resumed_seq": resumed.seq,
        "cut": events.get("audit.torn_record_cut", {}).get("text"),
        "log": log,
    }


def main() -> None:
    good = _chain(3)
    heads = [(record["seq"], record["record_hash"]) for record in good]
    head = heads[-1]

    def altered(index: int) -> list[dict[str, Any]]:
        records = _chain(3)
        records[index]["principal"] = "mallory"
        return records

    corpus = {
        "genesis": audit_chain.GENESIS_HASH,
        "chain": good,
        "canonical": audit_chain._canonical_payload(
            seq=1,
            ts=1_700_000_000.0,
            mono_ns=1000,
            action="session_create",
            principal="ada",
            tenant_id="acme",
            session_id="sess-1",
            session_tenant_id=None,
            source_ip="203.0.113.7",
            detail={"z": 1, "a": {"nested": True}},
            prev_hash=audit_chain.GENESIS_HASH,
        ).decode("utf-8"),
        "verified": [
            {
                "name": "an empty log",
                "records": [],
                "expected_head": None,
                "result": _result(audit_chain.verify_records([])),
            },
            {
                "name": "a good chain",
                "records": good,
                "expected_head": None,
                "result": _result(audit_chain.verify_records(good)),
            },
            {
                "name": "a good chain with the head it should have",
                "records": good,
                "expected_head": list(head),
                "result": _result(audit_chain.verify_records(good, expected_head=head)),
            },
            {
                "name": "a good chain with the wrong head sequence",
                "records": good,
                "expected_head": [99, head[1]],
                "result": _result(audit_chain.verify_records(good, expected_head=(99, head[1]))),
            },
            {
                "name": "a good chain with the wrong head hash",
                "records": good,
                "expected_head": [head[0], "0" * 64],
                "result": _result(audit_chain.verify_records(good, expected_head=(head[0], "0" * 64))),
            },
            {
                "name": "the end cut off",
                "records": good[:2],
                "expected_head": list(head),
                "result": _result(audit_chain.verify_records(good[:2], expected_head=head)),
            },
            {
                "name": "an empty log with a head expected",
                "records": [],
                "expected_head": list(head),
                "result": _result(audit_chain.verify_records([], expected_head=head)),
            },
            *(
                {
                    "name": name,
                    "records": records,
                    "expected_head": None,
                    "result": _result(audit_chain.verify_records(records)),
                }
                for name, records in _tampered()
            ),
        ],
        "startup": [
            asyncio.run(_startup_case(*case))
            for case in (
                ("a first start", None, None),
                ("a restart with nothing recorded", None, (0, audit_chain.GENESIS_HASH)),
                ("a restart with an empty log", 0, (0, audit_chain.GENESIS_HASH)),
                ("records written after a head without any", 3, (0, audit_chain.GENESIS_HASH)),
                ("a restart with every record", 3, head),
                ("a crash before the last record's head was kept", 3, heads[1]),
                ("a crash long after a head was kept", 3, heads[0]),
                ("another log, longer than the head", 3, (1, "f" * 64)),
                ("the head of another record", 3, (2, heads[0][1])),
                ("a record altered after the head", altered(2), heads[0]),
                ("a record altered before the head", altered(0), heads[1]),
                ("a record removed after the head", [good[0], good[2]], heads[0]),
                ("the end cut off", 2, head),
                ("the log emptied", 0, head),
                ("the log deleted", None, head),
            )
        ],
        "torn": [{"name": name, **asyncio.run(_start(text, head))} for name, text, head in _torn_logs()],
        "torn_bytes": [{"name": name, **asyncio.run(_start_bytes(data, head))} for name, data, head in _torn_bytes()],
        "written": [_written_case(*case) for case in WRITTEN]
        + [_written_case(name, '"ada"', "{}", *tenants) for name, *tenants in WRITTEN_OF],
        "max_record_depth": audit_chain.MAX_RECORD_DEPTH,
        "unreadable": [
            {"name": name, "bytes_hex": data.hex(), "result": _verify_bytes(data)} for name, data in _unreadable_logs()
        ],
        "lines": [{"name": name, "text": text, "result": _verify_text(text)} for name, text in _raw_logs()],
    }
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n")
    print(f"wrote {OUT} ({len(corpus['verified'])} verifications, {len(corpus['lines'])} logs)")


if __name__ == "__main__":
    main()
