#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A write that stopped half way costs one record at most, and accepts no other loss."""

from __future__ import annotations

import errno
import json
import os
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

import pytest

from provide.uterm.server.app import factory_components
from provide.uterm.server.app.factory_components import resume_audit_chain
from provide.uterm.server.audit import audit_event, configure_audit_chain
from provide.uterm.server.audit_chain import AuditChain, verify_audit_log


@pytest.fixture(autouse=True)
def _no_chain() -> Iterator[None]:
    yield
    configure_audit_chain(None)


def _log(path: Path, records: int = 3) -> list[tuple[int, str]]:
    chain = AuditChain(path)
    heads = []
    for number in range(records):
        record = chain.append("event", principal="ada", detail={"n": number, "note": "é"})
        heads.append((record.seq, record.record_hash))
    return heads


async def _restart(path: Path, head: tuple[int, str] | None) -> tuple[AuditChain, list[tuple[str, dict[str, Any]]]]:
    """A server start on the log, and what it audited."""
    engine: Any = mock.Mock(get_audit_head=mock.AsyncMock(return_value=head), set_audit_head=mock.AsyncMock())
    config: Any = SimpleNamespace(audit=SimpleNamespace(chain_file=str(path)))
    events: list[tuple[str, dict[str, Any]]] = []

    def record(action: str, *, detail: dict[str, Any]) -> None:
        events.append((action, detail))
        audit_event(action, detail=detail)

    chain = await resume_audit_chain(config, engine, audit_event=record)
    assert engine.set_audit_head.await_args.args == (chain.seq, chain.last_hash)
    return chain, events


class TestAStart:
    @pytest.mark.parametrize("kept", [1, 6, 9, 40, -2, -1])
    async def test_a_torn_last_record_is_cut_off_and_named(self, tmp_path: Path, kept: int) -> None:
        path = tmp_path / "audit.log"
        heads = _log(path)
        whole, last = path.read_bytes().rsplit(b"\n", 2)[0] + b"\n", path.read_bytes().splitlines()[-1]
        torn = last[:kept]
        path.write_bytes(whole + torn)

        chain, events = await _restart(path, heads[0])

        assert events == [("audit.torn_record_cut", {"text": torn.decode("utf-8", "replace")})]
        assert path.read_bytes().startswith(whole + b'{"seq":3,')
        chain.append("later")
        result = verify_audit_log(path, checkpoint=heads[1])
        assert (result.ok, result.count) == (True, 4)

    async def test_a_torn_character(self, tmp_path: Path) -> None:
        path = tmp_path / "audit.log"
        _log(path)
        data = path.read_bytes()
        path.write_bytes(data[: data.rindex("é".encode()) + 1])
        _, events = await _restart(path, None)
        assert events[0][1]["text"].endswith('"note":"\ufffd')
        assert verify_audit_log(path).ok

    async def test_a_torn_first_record(self, tmp_path: Path) -> None:
        path = tmp_path / "audit.log"
        path.write_bytes(b'{"seq":1,"ts":17')
        chain, events = await _restart(path, None)
        assert (chain.seq, events) == (1, [("audit.torn_record_cut", {"text": '{"seq":1,"ts":17'})])
        assert verify_audit_log(path).ok

    async def test_a_record_that_lacks_only_its_line_end(self, tmp_path: Path) -> None:
        path = tmp_path / "audit.log"
        heads = _log(path)
        path.write_bytes(path.read_bytes()[:-1])
        chain, events = await _restart(path, heads[2])
        assert (chain.seq, events) == (3, [])
        chain.append("later")
        assert verify_audit_log(path).count == 4

    @pytest.mark.parametrize(
        "case", ["behind the head", "altered", "whole", "another", "no record", "deep", "no text", "a line"]
    )
    async def test_nothing_else_is_accepted(self, tmp_path: Path, case: str) -> None:
        path = tmp_path / "audit.log"
        heads = _log(path)
        lines = path.read_bytes().splitlines(keepends=True)
        head = heads[1]
        if case == "behind the head":
            head = heads[2]
            lines[2] = lines[2][:40]
        elif case == "altered":
            lines[0] = lines[0].replace(b"ada", b"eve")
            lines[2] = lines[2][:40]
        elif case == "whole":
            lines[2] = lines[2].replace(b"ada", b"eve")[:-1]
        elif case == "another":
            lines[2] = lines[2].replace(b'"seq":3', b'"seq":4')[:40]
        elif case == "no record":
            lines[2] = b"\0" * 40
        elif case == "deep":
            lines[2] = b'{"seq":3,"ts":' + b"[" * 200_000
        elif case == "no text":
            lines[2] = lines[2].replace(b"ada", b"a\xc3a")[:-1]
        else:
            lines[2] = lines[2][:40] + b"\n"
        data = b"".join(lines)
        path.write_bytes(data)

        _, events = await _restart(path, head)

        assert [action for action, _ in events] == ["audit.chain_integrity_alarm"]
        # What is recorded from now on can be read, even behind half a line.
        assert path.read_bytes() == data.rstrip(b"\n") + b"\n"
        assert not verify_audit_log(path).ok

    async def test_a_log_that_cannot_be_cut_raises_the_alarm(self, tmp_path: Path) -> None:
        path = tmp_path / "audit.log"
        heads = _log(path)
        data = path.read_bytes()[:-9]
        path.write_bytes(data)
        with mock.patch.object(factory_components, "cut_torn_record", side_effect=PermissionError):
            _, events = await _restart(path, heads[1])
        assert events == [("audit.chain_integrity_alarm", {"reason": "unparseable line 3", "first_bad_seq": 3})]
        assert path.read_bytes() == data


class TestAnAppend:
    def test_a_short_write_is_finished(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        write = os.write
        monkeypatch.setattr(os, "write", lambda fd, data: write(fd, data[:7]))
        _log(tmp_path / "audit.log")
        assert verify_audit_log(tmp_path / "audit.log").count == 3

    @pytest.mark.parametrize("failing", ["write", "fsync"])
    def test_a_failed_write_leaves_nothing_behind(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, failing: str
    ) -> None:
        path = tmp_path / "audit.log"
        chain = AuditChain(path)
        chain.append("before")
        data = path.read_bytes()
        with monkeypatch.context() as patch:
            _full_disk(patch, failing)
            with pytest.raises(OSError, match="No space left"):
                chain.append("lost")
        assert (path.read_bytes(), chain.seq) == (data, 1)
        chain.append("after")
        assert verify_audit_log(path).count == 2

    def test_what_could_not_be_taken_back_is_not_written_behind(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        path = tmp_path / "audit.log"
        chain = AuditChain(path)
        chain.append("before")
        with monkeypatch.context() as patch:
            patch.setattr(os, "ftruncate", mock.Mock(side_effect=PermissionError))
            with patch.context() as full:
                _full_disk(full, "write")
                with pytest.raises(PermissionError):
                    chain.append("lost")
            torn = path.read_bytes()
            assert not torn.endswith(b"\n")
            with pytest.raises(PermissionError):
                chain.append("lost as well")
            assert path.read_bytes() == torn
        chain.append("after")
        assert verify_audit_log(path).count == 2
        assert json.loads(path.read_text().splitlines()[1])["action"] == "after"


def _full_disk(patch: pytest.MonkeyPatch, failing: str) -> None:
    """Have the disk fill up in the middle of a record, or when it is flushed."""
    full = OSError(errno.ENOSPC, "No space left on device")
    write, room = os.write, [9]

    def write_some(fd: int, data: bytes) -> int:
        if not room[0]:
            raise full
        written = write(fd, data[: room[0]])
        room[0] -= written
        return written

    if failing == "write":
        patch.setattr(os, "write", write_some)
    else:
        patch.setattr(os, "fsync", mock.Mock(side_effect=full))
