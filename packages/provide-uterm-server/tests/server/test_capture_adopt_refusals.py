#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the login-record scan says about each record it does not adopt.

A record is root's word about a login, so every refusal names its reason: a
warning for a record nobody should have written, debug for what a crash leaves.
"""

from __future__ import annotations

import contextlib
import errno
import json
import os
import stat
import threading
from pathlib import Path
from typing import Any
from unittest.mock import ANY, AsyncMock, MagicMock, call

import pytest

from provide.uterm.server import capture_adopt, pam_integration
from provide.uterm.server.config_schema import PamConfig

PID = 4242
TICKS = 777
SESSION_ID = f"pam-alice-capture-{PID}-{TICKS}"
#: What every scan here replaces, but for one.
_ON_OPEN = pam_integration._on_open


class _Scan:
    """A capture directory with one record in it, and what the scan logged."""

    def __init__(self, directory: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.directory = directory
        self.record = directory / f"uterm-cap-{PID}.login"
        self.owner = 0
        self.registry = MagicMock(get_definition=AsyncMock(return_value=None))
        self.opened = AsyncMock()
        self.logger = MagicMock()
        self.fields: dict[str, Any] = {
            "event": "open",
            "username": "alice",
            "tty": "ssh",
            "pid": PID,
            "mode": "capture",
            "capture_socket": f"{directory}/uterm-cap-{PID}.sock",
            "start_ticks": TICKS,
        }
        monkeypatch.setattr(capture_adopt, "logger", self.logger)
        monkeypatch.setattr(pam_integration, "_on_open", self.opened)
        monkeypatch.setattr(pam_integration, "_process_start_ticks", lambda pid: TICKS if pid == PID else None)
        self.directory_owner = os.geteuid()
        real_fstat = os.fstat

        def fstat(fd: int) -> os.stat_result:
            fields = list(real_fstat(fd))
            fields[4] = self.directory_owner if stat.S_ISDIR(fields[0]) else self.owner
            return os.stat_result(fields)

        monkeypatch.setattr(os, "fstat", fstat)

    def write(self, **changed: Any) -> None:
        self.record.write_text(json.dumps({**self.fields, **changed}) + "\n")
        self.record.chmod(0o640)

    async def run(self) -> tuple[int, int]:
        cfg = PamConfig(mode="capture", capture_socket_dir=str(self.directory))
        return await capture_adopt.scan_login_records(cfg, self.registry)

    async def refused(self, level: str, message: str, *args: Any) -> None:
        assert await self.run() == (0, 1)
        self.opened.assert_not_awaited()
        done = call.info("pam_capture_adopt_scan_complete adopted=%d skipped=%d dir=%s", 0, 1, str(self.directory))
        assert self.logger.mock_calls == [getattr(call, level)(message, *args), done]
        await self.counts_one_and_goes_on()

    async def not_read(self, reason: str) -> None:
        await self.refused("warning", "pam_capture_adopt_skipped path=%s reason=%s", self.record, reason)

    async def counts_one_and_goes_on(self) -> None:
        """Between two records that are no good either, all three are counted."""
        for pid in (1, 9999):
            (self.directory / f"uterm-cap-{pid}.login").write_text("not json")
        assert await self.run() == (0, 3)


@pytest.fixture
def scan(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> _Scan:
    # Resolved: the temporary directory of macOS is behind a symlink.
    directory = tmp_path.resolve() / "capture"
    directory.mkdir()
    built = _Scan(directory, monkeypatch)
    built.write()
    return built


async def test_a_good_record_is_adopted(scan: _Scan) -> None:
    metric = MagicMock()
    logins = pam_integration.OpenLogins()
    cfg = PamConfig(mode="capture", capture_socket_dir=str(scan.directory))
    done = await capture_adopt.scan_login_records(cfg, scan.registry, logins, on_metric=metric)

    assert done == (1, 0)
    scan.registry.get_definition.assert_awaited_once_with(SESSION_ID)
    scan.opened.assert_awaited_once_with(
        ANY, cfg, scan.registry, logins.bridges, logins, on_metric=metric, adopted=True, egress_proxy_url=None
    )
    assert scan.opened.await_args is not None
    assert scan.opened.await_args.args[0].username == "alice"
    assert scan.logger.mock_calls == [
        call.info("pam_capture_adopted session_id=%s pid=%d", SESSION_ID, PID),
        call.info("pam_capture_adopt_scan_complete adopted=%d skipped=%d dir=%s", 1, 0, str(scan.directory)),
    ]


async def test_a_restored_login_is_remembered_for_its_close(scan: _Scan) -> None:
    scan.registry.get_definition.return_value = object()
    logins = pam_integration.OpenLogins()
    cfg = PamConfig(mode="capture", capture_socket_dir=str(scan.directory))
    assert await capture_adopt.scan_login_records(cfg, scan.registry, logins) == (0, 1)
    scan.opened.assert_not_awaited()
    assert logins == {("alice", PID): SESSION_ID}


async def test_a_directory_without_records_is_not_reported(scan: _Scan) -> None:
    scan.record.rename(scan.directory / "something-else")
    assert await scan.run() == (0, 0)
    assert scan.logger.mock_calls == []


async def test_a_record_that_goes_away_is_skipped(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(capture_adopt, "_read_record", MagicMock(side_effect=FileNotFoundError))
    assert await scan.run() == (0, 1)
    scan.opened.assert_not_awaited()
    assert scan.logger.warning.mock_calls == []
    await scan.counts_one_and_goes_on()


async def test_a_record_that_is_a_symlink_is_refused(scan: _Scan) -> None:
    scan.record.rename(scan.directory / "elsewhere")
    scan.record.symlink_to(scan.directory / "elsewhere")
    await scan.not_read("read_failed error=ELOOP")


@pytest.mark.parametrize("make", [Path.mkdir, os.mkfifo])
async def test_a_record_that_is_no_file_is_refused_at_once(scan: _Scan, make: Any) -> None:
    scan.record.unlink()
    make(scan.record)
    waited = threading.Event()

    def end_the_wait() -> None:
        """Whoever opens a FIFO waits for its writer, and no timeout of the loop ends that."""
        waited.set()
        with contextlib.suppress(OSError):
            os.close(os.open(scan.record, os.O_WRONLY | os.O_NONBLOCK))

    timer = threading.Timer(10, end_the_wait)
    timer.start()
    try:
        await scan.not_read("not_regular_file")
        assert not waited.is_set()
    finally:
        timer.cancel()


async def test_the_file_that_is_judged_is_the_file_that_is_read(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    """Whatever is put at the path after the checks is not what is adopted."""
    judged = os.fstat

    def swap(fd: int) -> os.stat_result:
        info = judged(fd)
        if stat.S_ISREG(info.st_mode):
            forged = scan.directory / "forged"
            forged.write_text(json.dumps({**scan.fields, "username": "mallory"}))
            forged.rename(scan.record)
        return info

    monkeypatch.setattr(os, "fstat", swap)
    assert await scan.run() == (1, 0)
    assert scan.opened.await_args is not None
    assert scan.opened.await_args.args[0].username == "alice"


async def test_the_directory_that_is_judged_is_the_directory_that_is_read(
    scan: _Scan, monkeypatch: pytest.MonkeyPatch
) -> None:
    judged = os.fstat

    def swap(fd: int) -> os.stat_result:
        info = judged(fd)
        if stat.S_ISDIR(info.st_mode):
            scan.directory.rename(scan.directory.with_name("aside"))
            scan.directory.mkdir()
            scan.write(username="mallory")
        return info

    monkeypatch.setattr(os, "fstat", swap)
    assert await scan.run() == (1, 0)
    assert scan.opened.await_args is not None
    assert scan.opened.await_args.args[0].username == "alice"


async def _nothing_is_read(scan: _Scan, reason: str) -> None:
    assert await scan.run() == (0, 0)
    scan.opened.assert_not_awaited()
    assert scan.logger.mock_calls == [
        call.warning("pam_capture_adopt_skipped dir=%s reason=%s", str(scan.directory), reason)
    ]


async def test_a_directory_of_another_user_is_refused(scan: _Scan) -> None:
    scan.directory_owner = os.geteuid() + 1
    await _nothing_is_read(scan, f"wrong_owner uid={os.geteuid() + 1}")


async def test_a_directory_of_root_is_read(scan: _Scan) -> None:
    scan.directory_owner = 0
    assert await scan.run() == (1, 0)


@pytest.mark.parametrize("mode", [0o777, 0o1777, 0o702])
async def test_a_directory_anybody_can_write_is_refused(scan: _Scan, mode: int) -> None:
    scan.directory.chmod(mode)
    await _nothing_is_read(scan, f"writable mode={mode:o}")


@pytest.mark.parametrize("mode", [0o700, 0o755, 0o1770])
async def test_a_directory_the_capture_group_can_write_is_read(scan: _Scan, mode: int) -> None:
    scan.directory.chmod(mode)
    assert await scan.run() == (1, 0)


async def test_a_directory_that_is_none_is_refused(scan: _Scan) -> None:
    scan.record.unlink()
    scan.directory.rmdir()
    scan.directory.touch()
    await _nothing_is_read(scan, "read_failed error=ENOTDIR")


async def test_no_descriptor_is_left_open(scan: _Scan) -> None:
    async def lowest_free() -> int:
        fd = os.open(os.devnull, os.O_RDONLY)
        os.close(fd)
        return fd

    free = await lowest_free()
    (scan.directory / "uterm-cap-1.login").mkdir()
    await scan.run()
    scan.directory.chmod(0o777)
    await scan.run()
    assert await lowest_free() == free


async def test_a_record_naming_another_login_is_refused(scan: _Scan) -> None:
    scan.write(pid=1)
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=pid_mismatch got=%d", scan.record, 1)


async def test_a_record_that_root_does_not_own_is_refused(scan: _Scan) -> None:
    scan.owner = 1000
    await scan.not_read("wrong_owner uid=1000")


@pytest.mark.parametrize("mode", [0o660, 0o642])
async def test_a_record_others_can_write_is_refused(scan: _Scan, mode: int) -> None:
    scan.record.chmod(mode)
    await scan.not_read(f"writable mode={mode:o}")


async def test_a_record_may_hold_16_kib_and_no_more(scan: _Scan) -> None:
    limit = 16 * 1024
    line = scan.record.read_bytes()
    scan.record.write_bytes(line + b" " * (limit - len(line)))
    assert await scan.run() == (1, 0)

    scan.opened.reset_mock()
    scan.logger.reset_mock()
    scan.record.write_bytes(line + b" " * (limit + 1 - len(line)))
    await scan.not_read("too_large")


async def test_no_more_is_read_than_tells_a_record_too_large(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    """A record can grow while it is read, so its size when opened is no bound."""
    asked: list[int | None] = []

    class _Endless:
        def __enter__(self) -> _Endless:
            return self

        def __exit__(self, *_exc: object) -> None: ...

        def read(self, size: int | None = None) -> bytes:
            asked.append(size)
            return b" " * (size or 1 << 20)

    monkeypatch.setattr(os, "fdopen", lambda *_args, **_kwargs: _Endless())
    await scan.not_read("too_large")
    assert set(asked) == {16 * 1024 + 1}


async def test_a_record_that_cannot_be_read_is_refused(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(os, "fdopen", MagicMock(side_effect=OSError(errno.EIO, "disk")))
    await scan.not_read("read_failed error=EIO")


async def test_a_record_that_is_not_json_is_refused(scan: _Scan) -> None:
    scan.record.write_text("not json")
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=bad_json", scan.record)


@pytest.mark.parametrize(("event", "mode"), [("close", "capture"), ("open", "notify")])
async def test_a_record_of_another_event_is_refused(scan: _Scan, event: str, mode: str) -> None:
    scan.write(event=event, mode=mode)
    await scan.refused(
        "warning",
        "pam_capture_adopt_skipped path=%s reason=wrong_event event=%s mode=%s",
        scan.record,
        event,
        mode,
    )


async def test_a_record_naming_another_socket_is_refused(scan: _Scan) -> None:
    scan.write(capture_socket="/run/other.sock")
    await scan.refused(
        "warning",
        "pam_capture_adopt_skipped path=%s reason=socket_mismatch expected=%s got=%s",
        scan.record,
        scan.fields["capture_socket"],
        "/run/other.sock",
    )


async def test_a_socket_that_leads_out_of_the_directory_is_refused(
    scan: _Scan, tmp_path_factory: pytest.TempPathFactory
) -> None:
    Path(scan.fields["capture_socket"]).symlink_to(tmp_path_factory.mktemp("outside") / "a.sock")
    await scan.refused(
        "warning",
        "pam_capture_adopt_skipped path=%s reason=socket_not_confined socket=%s",
        scan.record,
        scan.fields["capture_socket"],
    )


async def test_a_socket_whose_path_cannot_be_resolved_is_refused(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(Path, "resolve", MagicMock(side_effect=PermissionError))
    await scan.refused(
        "warning",
        "pam_capture_adopt_skipped path=%s reason=socket_resolve_failed socket=%s",
        scan.record,
        scan.fields["capture_socket"],
    )


async def test_a_record_without_a_start_time_is_left_quietly(scan: _Scan) -> None:
    scan.write(start_ticks=None)
    await scan.refused("debug", "pam_capture_adopt_skipped path=%s reason=no_start_ticks", scan.record)


@pytest.mark.parametrize("now", [None, TICKS + 1])
async def test_a_login_that_ended_is_left_quietly(
    scan: _Scan, monkeypatch: pytest.MonkeyPatch, now: int | None
) -> None:
    monkeypatch.setattr(pam_integration, "_process_start_ticks", lambda _pid: now)
    await scan.refused("debug", "pam_capture_adopt_skipped path=%s reason=login_dead pid=%d", scan.record, PID)


async def test_a_session_that_is_already_there_is_left_quietly(scan: _Scan) -> None:
    scan.registry.get_definition.return_value = object()
    await scan.refused(
        "debug",
        "pam_capture_adopt_skipped path=%s reason=already_in_registry session_id=%s",
        scan.record,
        SESSION_ID,
    )


async def test_a_session_that_cannot_be_opened_is_reported(scan: _Scan) -> None:
    failure = RuntimeError("socket in use")
    scan.opened.side_effect = failure
    assert await scan.run() == (0, 1)
    assert scan.logger.mock_calls[0] == call.warning(
        "pam_capture_adopt_failed session_id=%s pid=%d error=%s", SESSION_ID, PID, failure
    )
    await scan.counts_one_and_goes_on()


async def test_a_login_whose_session_was_not_made_is_not_counted_as_adopted(
    scan: _Scan, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Making it says itself why it failed; here it must not say that all went well."""
    monkeypatch.setattr(pam_integration, "_on_open", _ON_OPEN)
    scan.registry.create_session = AsyncMock(side_effect=ValueError("too many sessions"))
    assert await scan.run() == (0, 1)
    done = call.info("pam_capture_adopt_scan_complete adopted=%d skipped=%d dir=%s", 0, 1, str(scan.directory))
    assert scan.logger.mock_calls == [done]
    await scan.counts_one_and_goes_on()

    scan.registry.create_session = AsyncMock()
    assert await scan.run() == (1, 2)


async def test_only_writing_is_what_others_may_not_do(scan: _Scan) -> None:
    scan.record.chmod(0o755)
    assert await scan.run() == (1, 0)


async def test_one_bad_record_does_not_stop_the_rest(scan: _Scan) -> None:
    (scan.directory / "a-stray-file").touch()
    for bad in (1, 2, 9999):
        (scan.directory / f"uterm-cap-{bad}.login").write_text("not json")
    assert await scan.run() == (1, 3)
