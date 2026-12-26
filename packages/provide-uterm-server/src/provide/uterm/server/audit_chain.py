#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tamper-evident WORM audit chain primitive + verifier.

Each appended record carries a monotonic sequence number, a wall-clock and a
monotonic timestamp, and a ``prev_hash`` linking it to the previous record's
``record_hash`` (sha256 over the record's canonical payload). Because every
record's hash covers its predecessor's hash, *any* insertion, deletion,
reordering, or content modification breaks the chain and is detectable by the
verifier.

This is tamper-*evident*, not tamper-*proof*: a writer with the file can still
rewrite the whole log. True immutability requires an append-only sink + an
externally anchored head; that wiring (and cross-instance anchoring) is the
subject of a later sub-task. This module provides only the chain primitive,
the 0600 append-only file sink, and the verification routines.
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import re
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger
from provide.uterm.file_io import try_fchmod

if TYPE_CHECKING:
    from collections.abc import Callable, Iterable

logger = get_logger(__name__)

# The prev_hash of the very first record in a chain (no predecessor). 64 hex
# zeros so it is the same width as a real sha256 digest.
GENESIS_HASH = "0" * 64

# Keys required on a record dict for verification. Mirrors AuditRecord fields.
_RECORD_KEYS = (
    "seq",
    "ts",
    "mono_ns",
    "action",
    "principal",
    "tenant_id",
    "session_id",
    "session_tenant_id",
    "source_ip",
    "detail",
    "prev_hash",
    "record_hash",
)


# How deep a line of the log may nest, the record itself being 1. Fixed, because
# the depth a JSON parser gives up at is its own, and the verdict must not be.
MAX_RECORD_DEPTH = 64


def _canonical_payload(
    *,
    seq: int,
    ts: float,
    mono_ns: int,
    action: str,
    principal: str,
    tenant_id: str | None,
    session_id: str,
    session_tenant_id: str | None,
    source_ip: str,
    detail: dict[str, Any],
    prev_hash: str,
) -> bytes:
    """Deterministic serialization of every field EXCEPT the record's own hash.

    This is THE canonical form: ``compute_record_hash`` digests it, and the
    verifier recomputes it identically from a record's fields. ``prev_hash`` is
    included, so each record's hash chains onto its predecessor.

    ``default=str`` guarantees an exotic value buried in ``detail`` (a set, a
    custom object, ...) can never raise during an audit append — auditing must
    never crash the action it records.
    """
    return json.dumps(
        {
            "seq": seq,
            "ts": ts,
            "mono_ns": mono_ns,
            "action": action,
            "principal": principal,
            "tenant_id": tenant_id,
            "session_id": session_id,
            "session_tenant_id": session_tenant_id,
            "source_ip": source_ip,
            "detail": detail,
            "prev_hash": prev_hash,
        },
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
        allow_nan=False,
        default=str,
    ).encode("utf-8")


def compute_record_hash(payload: bytes) -> str:
    """Return the sha256 hex digest of a canonical payload.

    sha256 is used as an integrity/linking hash, not for password storage.
    """
    return hashlib.sha256(payload).hexdigest()


@dataclass(frozen=True, slots=True)
class AuditRecord:
    """One immutable record in the audit chain."""

    seq: int
    ts: float
    mono_ns: int
    action: str
    principal: str
    tenant_id: str | None
    session_id: str
    session_tenant_id: str | None
    source_ip: str
    detail: dict[str, Any]
    prev_hash: str
    record_hash: str

    def to_dict(self) -> dict[str, Any]:
        """Return the plain dict written as one JSON line (includes record_hash)."""
        return {
            "seq": self.seq,
            "ts": self.ts,
            "mono_ns": self.mono_ns,
            "action": self.action,
            "principal": self.principal,
            "tenant_id": self.tenant_id,
            "session_id": self.session_id,
            "session_tenant_id": self.session_tenant_id,
            "source_ip": self.source_ip,
            "detail": self.detail,
            "prev_hash": self.prev_hash,
            "record_hash": self.record_hash,
        }

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> AuditRecord:
        """Rebuild an AuditRecord from a parsed JSON line."""
        return cls(
            seq=d["seq"],
            ts=d["ts"],
            mono_ns=d["mono_ns"],
            action=d["action"],
            principal=d["principal"],
            tenant_id=d["tenant_id"],
            session_id=d["session_id"],
            session_tenant_id=d["session_tenant_id"],
            source_ip=d["source_ip"],
            detail=d["detail"],
            prev_hash=d["prev_hash"],
            record_hash=d["record_hash"],
        )


class AuditChain:
    """Append-only, hash-chained audit log backed by a 0600 file."""

    def __init__(
        self,
        path: str | os.PathLike[str],
        *,
        seq: int = 0,
        last_hash: str = GENESIS_HASH,
        clock: Callable[[], float] = time.time,
        mono: Callable[[], int] = time.monotonic_ns,
        on_head: Callable[[int, str], None] | None = None,
    ) -> None:
        """Create a chain writer.

        Parameters
        ----------
        path:
            Destination JSONL file (created 0600 if absent, tightened to 0600
            if it pre-existed with looser perms).
        seq / last_hash:
            Resume state — the head sequence number and hash to continue from.
        clock / mono:
            Injectable wall-clock and monotonic clocks (for deterministic tests).
        on_head:
            Optional callback invoked ``(seq, record_hash)`` after each append;
            a later sub-task passes the control-plane head-persist writer here.
        """
        self._path = os.fspath(path)
        self._seq = seq
        self._last_hash = last_hash
        self._clock = clock
        self._mono = mono
        self._on_head = on_head
        self._lock = threading.Lock()
        # Where the whole records end, if a part of one is behind them.
        self._torn_at: int | None = None
        if not hasattr(os, "fchmod"):  # pragma: no cover - exercised only on Windows CI
            logger.warning("audit_chain_0600_permission_unavailable_on_windows", path=self._path)

    @property
    def seq(self) -> int:
        """Current head sequence number."""
        return self._seq

    @property
    def last_hash(self) -> str:
        """Current head record hash."""
        return self._last_hash

    def _write_line(self, line: str) -> None:
        """Append one line to the 0600 file, durably.

        Open-per-append keeps the implementation simple and safe: O_APPEND makes
        each write land atomically at end-of-file even with concurrent writers,
        and the in-process lock keeps seq/last_hash consistent. fsync ensures the
        record reaches disk before the audited action is acknowledged.

        Behind half a line no record could be read, so one that was not written
        whole is taken back; until it is, nothing is written.
        """
        fd = os.open(self._path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
        try:
            # Enforce 0600 even if the file pre-existed with looser perms — an
            # audit log must never be world-readable. fchmod targets the open fd
            # (no TOCTOU on the path). Not available on Windows, which has no
            # POSIX permission bits — best-effort no-op there (warned about once
            # in __init__).
            try_fchmod(fd, 0o600)
            if self._torn_at is not None:
                self._take_back(fd, self._torn_at)
            size = os.fstat(fd).st_size
            try:
                data = line.encode("utf-8")
                while data:
                    data = data[os.write(fd, data) :]
                os.fsync(fd)
            except OSError:
                self._take_back(fd, size)
                raise
        finally:
            os.close(fd)

    def _take_back(self, fd: int, size: int) -> None:
        self._torn_at = size
        os.ftruncate(fd, size)
        self._torn_at = None

    def append(
        self,
        action: str,
        *,
        principal: str = "",
        tenant_id: str | None = None,
        session_id: str = "",
        session_tenant_id: str | None = None,
        source_ip: str = "",
        detail: dict[str, Any] | None = None,
    ) -> AuditRecord:
        """Append a new audit record, returning it.

        Field names match :func:`provide.uterm.server.audit.audit_event` so a
        later sub-task can wire the two 1:1.
        """
        with self._lock:
            seq = self._seq + 1
            ts = self._clock()
            mono_ns = self._mono()
            detail_d = detail or {}
            fields = _as_read_back(
                {
                    "seq": seq,
                    "ts": ts,
                    "mono_ns": mono_ns,
                    "action": action,
                    "principal": principal,
                    "tenant_id": tenant_id,
                    "session_id": session_id,
                    "session_tenant_id": session_tenant_id,
                    "source_ip": source_ip,
                    "detail": detail_d,
                    "prev_hash": self._last_hash,
                }
            )
            record_hash = compute_record_hash(_canonical_payload(**fields))
            record = AuditRecord(**fields, record_hash=record_hash)
            line = json.dumps(record.to_dict(), separators=(",", ":"), ensure_ascii=False) + "\n"
            self._write_line(line)
            self._seq = seq
            self._last_hash = record_hash
            if self._on_head is not None:
                self._on_head(seq, record_hash)
            return record

    def anchor(self) -> AuditRecord:
        """Append a checkpoint record snapshotting the head before this record.

        A periodic anchor lets an external notary countersign the head;
        cross-instance/external anchoring is deferred to the HA design.
        """
        anchored_seq = self._seq
        anchored_hash = self._last_hash
        return self.append(
            "audit.anchor",
            detail={"anchored_seq": anchored_seq, "anchored_hash": anchored_hash},
        )

    def close(self) -> None:
        """No-op close (open-per-append keeps no long-lived fd); present for API symmetry."""


@dataclass(frozen=True, slots=True)
class VerifyResult:
    """Outcome of verifying an audit chain."""

    ok: bool
    count: int
    head_seq: int | None
    head_hash: str | None
    first_bad_seq: int | None
    reason: str | None


def verify_records(
    records: Iterable[dict[str, Any]],
    *,
    genesis: str = GENESIS_HASH,
    expected_head: tuple[int, str] | None = None,
    checkpoint: tuple[int, str] | None = None,
) -> VerifyResult:
    """Verify a sequence of record dicts forms an unbroken hash chain.

    The first record establishes the starting sequence number; thereafter the
    sequence must strictly increment by 1. Each record's ``prev_hash`` must
    equal the running hash, and its ``record_hash`` must equal the recomputed
    canonical hash of its own fields. On the FIRST failure a non-ok result is
    returned (never raised). If ``expected_head`` is supplied, the final
    ``(seq, hash)`` must equal it (catches end-truncation / rollback). A
    ``checkpoint`` is a head the log had once: some record must be it, and more
    may follow, as after a crash that came before the next checkpoint.
    """
    prev = genesis
    expected_seq: int | None = None
    count = 0
    last_seq: int | None = None
    last_hash: str | None = None
    checkpoint_missing = checkpoint is not None

    for record in records:
        count += 1
        try:
            for key in _RECORD_KEYS:
                if key not in record:
                    return VerifyResult(False, count, None, None, _seq_of(record), "malformed record")
            # The hash covers the known fields alone, so any other field could
            # be written into a sealed record without breaking the chain.
            if len(record) != len(_RECORD_KEYS):
                return VerifyResult(False, count, None, None, _seq_of(record), "malformed record")
            seq = record["seq"]
            if not isinstance(seq, int) or isinstance(seq, bool):
                return VerifyResult(False, count, None, None, _seq_of(record), "malformed record")
        except TypeError:
            return VerifyResult(False, count, None, None, None, "malformed record")

        if expected_seq is None:
            expected_seq = seq
        if seq != expected_seq:
            return VerifyResult(False, count, None, None, seq, "non-contiguous sequence")
        if record["prev_hash"] != prev:
            return VerifyResult(False, count, None, None, seq, "broken hash link")

        try:
            payload = _canonical_payload(
                seq=seq,
                ts=record["ts"],
                mono_ns=record["mono_ns"],
                action=record["action"],
                principal=record["principal"],
                tenant_id=record["tenant_id"],
                session_id=record["session_id"],
                session_tenant_id=record["session_tenant_id"],
                source_ip=record["source_ip"],
                detail=record["detail"],
                prev_hash=record["prev_hash"],
            )
        except (ValueError, RecursionError):
            # It has no canonical form (a lone surrogate, say), so no hash.
            return VerifyResult(False, count, None, None, seq, "malformed record")
        if compute_record_hash(payload) != record["record_hash"]:
            return VerifyResult(False, count, None, None, seq, "record hash mismatch — content altered")

        prev = record["record_hash"]
        last_seq = seq
        last_hash = record["record_hash"]
        expected_seq += 1
        if (last_seq, last_hash) == checkpoint:
            checkpoint_missing = False

    if checkpoint_missing or (expected_head is not None and (last_seq, last_hash) != expected_head):
        return VerifyResult(False, count, last_seq, last_hash, last_seq, "head mismatch — log truncated or rolled back")

    return VerifyResult(True, count, last_seq, last_hash, None, None)


def _seq_of(record: Any) -> int | None:
    """Best-effort extraction of a record's seq for error reporting."""
    try:
        value = record.get("seq")
    except AttributeError:
        return None
    return value if isinstance(value, int) and not isinstance(value, bool) else None


class _DuplicateFieldError(ValueError):
    """A JSON object names one field twice."""


def _object_without_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """Build a JSON object, refusing one that names a field twice.

    ``json`` keeps the last of the two, so the hash would verify while the line
    still shows a reader (or another parser) the first.
    """
    result = dict(pairs)
    if len(result) != len(pairs):
        raise _DuplicateFieldError
    return result


def _nests_too_deep(value: Any) -> bool:
    """Whether *value* nests deeper than ``MAX_RECORD_DEPTH``; does not recurse."""
    level = [value]
    for _ in range(MAX_RECORD_DEPTH + 1):
        containers = [item for item in level if isinstance(item, dict | list)]
        if not containers:
            return False
        level = [child for item in containers for child in (item.values() if isinstance(item, dict) else item)]
    return True


def _parse_line(line: str) -> dict[str, Any]:
    """Parse one line; ``ValueError`` or ``RecursionError`` if it is no record at all."""
    line.encode("utf-8")  # Bytes that are not UTF-8 were read as lone surrogates.
    record: dict[str, Any] = json.loads(line, object_pairs_hook=_object_without_duplicates)
    if _nests_too_deep(record):
        raise ValueError("nested too deep")
    # An escaped one ("\ud800") has no UTF-8 form to hash either, and JSON has
    # no NaN and no number as large as 1e999, which Python reads all the same.
    json.dumps(record, ensure_ascii=False, allow_nan=False).encode("utf-8")
    return record


def _as_read_back(fields: dict[str, Any]) -> dict[str, Any]:
    """The *fields* of a record as whoever reads its line will find them.

    A detail may come out of a request, and one record that does not verify
    breaks the log for good. So a lone surrogate, which has no UTF-8 form, is
    replaced, and a detail that JSON cannot say, or that nests too deep for a
    record, is written as its text.
    """

    def read_back(fields: dict[str, Any]) -> dict[str, Any]:
        text = json.dumps(fields, ensure_ascii=False, allow_nan=False, default=str)
        return _parse_line(re.sub("[\ud800-\udfff]", "\ufffd", text))

    try:
        return read_back(fields)
    except (TypeError, ValueError, RecursionError):
        return read_back({**fields, "detail": {"unrepresentable": _text_of(fields["detail"])}})


def _text_of(detail: dict[str, Any]) -> str:
    try:
        return json.dumps(detail, separators=(",", ":"), default=str)
    except (TypeError, ValueError, RecursionError):
        return "it has no JSON form"


def verify_audit_log(
    path: str | os.PathLike[str],
    *,
    expected_head: tuple[int, str] | None = None,
    checkpoint: tuple[int, str] | None = None,
) -> VerifyResult:
    """Verify an on-disk JSONL audit log.

    Reads the file line by line, skipping blank lines; a non-blank line that is
    not UTF-8, not JSON, holds a lone surrogate or a number that is not finite,
    or nests deeper than ``MAX_RECORD_DEPTH`` is reported as ``unparseable line N`` (1-based), and an
    object naming a field twice, at any depth, as ``duplicate field on line N``.
    A missing file is reported rather than raised.
    """
    try:
        data = Path(path).read_bytes()
    except FileNotFoundError:
        return VerifyResult(False, 0, None, None, None, "audit log not found")
    return _verify_bytes(data, expected_head=expected_head, checkpoint=checkpoint)


def _verify_bytes(
    data: bytes,
    *,
    expected_head: tuple[int, str] | None = None,
    checkpoint: tuple[int, str] | None = None,
) -> VerifyResult:
    records: list[dict[str, Any]] = []
    lines = io.TextIOWrapper(io.BytesIO(data), encoding="utf-8", errors="surrogateescape")
    for index, raw in enumerate(lines, start=1):
        line = raw.strip()
        if not line:
            continue
        try:
            records.append(_parse_line(line))
        except _DuplicateFieldError:
            return VerifyResult(False, len(records), None, None, index, f"duplicate field on line {index}")
        except (ValueError, RecursionError):
            return VerifyResult(False, len(records), None, None, index, f"unparseable line {index}")

    return verify_records(records, expected_head=expected_head, checkpoint=checkpoint)


def end_last_line(path: str | os.PathLike[str]) -> None:
    """End the last line of a log if it has no line end."""
    with Path(path).open("r+b") as fh:
        data = fh.read()
        if data and not data.endswith(b"\n"):
            fh.write(b"\n")
            fh.flush()
            os.fsync(fh.fileno())


def cut_torn_record(path: str | os.PathLike[str], *, checkpoint: tuple[int, str] | None = None) -> bytes | None:
    """Cut off the record that a crash left half written, and return what there was of it.

    That is the beginning of the next record, without a line end, behind records
    that verify and go through the *checkpoint*. Any other log stays as it is, for
    what is wrong with it is no crash of ours.
    """
    with Path(path).open("r+b") as fh:
        data = fh.read()
        end = data.rfind(b"\n") + 1
        torn = data[end:]
        result = _verify_bytes(data[:end], checkpoint=checkpoint)
        begin = b'{"seq":%d,"ts":' % ((result.head_seq or 0) + 1)
        common = min(len(begin), len(torn))
        if not (torn and result.ok and torn[:common] == begin[:common]) or not _may_go_on(torn):
            return None
        fh.truncate(end)
        os.fsync(fh.fileno())
    return torn


def _may_go_on(data: bytes) -> bool:
    """Whether *data* may be a part of an object that was written to here.

    That is no whole JSON, and only its last character may be cut.
    """
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        return exc.reason == "unexpected end of data"
    try:
        json.loads(text)
    except ValueError:
        return True
    except RecursionError:
        pass  # No record of ours nests that deep, so this is no part of one.
    return False
