#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the login-record scan says about each record it does not adopt.

A record is root's word about a login, so every refusal names its reason: a
warning for a record nobody should have written, debug for what a crash leaves.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any
from unittest.mock import ANY, AsyncMock, MagicMock, call

import pytest

from provide.uterm.server import capture_adopt, pam_integration
from provide.uterm.server.config_schema import PamConfig

PID = 4242
TICKS = 777
SESSION_ID = f"pam-alice-capture-{PID}-{TICKS}"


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
        monkeypatch.setattr(Path, "lstat", lambda path: self._lstat(path))

    def _lstat(self, path: Path) -> os.stat_result:
        real = list(os.lstat(path))
        if path == self.record:
            real[4] = self.owner
        return os.stat_result(real[:10])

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

    async def counts_one_and_goes_on(self) -> None:
        """Count earlier skips and keep scanning after this refusal, in filename order."""
        for pid in (1, 9999):
            (self.directory / f"uterm-cap-{pid}.login").write_text("not json")
        assert await self.run() == (0, 3)
        self.logger.info.assert_called_with(
            "pam_capture_adopt_scan_complete adopted=%d skipped=%d dir=%s", 0, 3, str(self.directory)
        )


@pytest.fixture
def scan(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> _Scan:
    # Resolved: the temporary directory of macOS is behind a symlink.
    built = _Scan(tmp_path.resolve(), monkeypatch)
    built.write()
    return built


async def test_a_good_record_is_adopted(scan: _Scan) -> None:
    metric = MagicMock()
    instances: dict[tuple[str, int], str] = {}
    cfg = PamConfig(mode="capture", capture_socket_dir=str(scan.directory))
    done = await capture_adopt.scan_login_records(cfg, scan.registry, instances, on_metric=metric)

    assert done == (1, 0)
    scan.registry.get_definition.assert_awaited_once_with(SESSION_ID)
    scan.opened.assert_awaited_once_with(ANY, cfg, scan.registry, instances=instances, on_metric=metric, adopted=True)
    assert scan.opened.await_args is not None
    assert scan.opened.await_args.args[0].username == "alice"
    assert scan.logger.mock_calls == [
        call.info("pam_capture_adopted session_id=%s pid=%d", SESSION_ID, PID),
        call.info("pam_capture_adopt_scan_complete adopted=%d skipped=%d dir=%s", 1, 0, str(scan.directory)),
    ]


async def test_a_directory_without_records_is_not_reported(scan: _Scan) -> None:
    scan.record.rename(scan.directory / "something-else")
    assert await scan.run() == (0, 0)
    assert scan.logger.mock_calls == []


async def test_a_record_that_goes_away_is_skipped(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(Path, "lstat", MagicMock(side_effect=FileNotFoundError))
    assert await scan.run() == (0, 1)
    scan.opened.assert_not_awaited()
    scan.logger.warning.assert_not_called()
    await scan.counts_one_and_goes_on()


async def test_a_record_that_is_a_symlink_is_refused(scan: _Scan) -> None:
    scan.record.rename(scan.directory / "elsewhere")
    scan.record.symlink_to(scan.directory / "elsewhere")
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=not_regular_file", scan.record)


async def test_a_record_that_root_does_not_own_is_refused(scan: _Scan) -> None:
    scan.owner = 1000
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=wrong_owner uid=%d", scan.record, 1000)


@pytest.mark.parametrize("mode", [0o660, 0o642])
async def test_a_record_others_can_write_is_refused(scan: _Scan, mode: int) -> None:
    scan.record.chmod(mode)
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=writable mode=%o", scan.record, mode)


async def test_read_and_execute_permissions_do_not_make_a_record_writable(scan: _Scan) -> None:
    scan.record.chmod(0o755)
    assert await scan.run() == (1, 0)
    scan.opened.assert_awaited_once()


async def test_a_record_may_hold_16_kib_and_no_more(scan: _Scan) -> None:
    limit = 16 * 1024
    line = scan.record.read_bytes()
    scan.record.write_bytes(line + b" " * (limit - len(line)))
    assert await scan.run() == (1, 0)

    scan.opened.reset_mock()
    scan.logger.reset_mock()
    scan.record.write_bytes(line + b" " * (limit + 1 - len(line)))
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=too_large size=%d", scan.record, limit + 1)


async def test_a_record_that_cannot_be_read_is_refused(scan: _Scan, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(Path, "read_bytes", MagicMock(side_effect=PermissionError))
    await scan.refused("warning", "pam_capture_adopt_skipped path=%s reason=read_failed", scan.record)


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


async def test_one_bad_record_does_not_stop_the_rest(scan: _Scan) -> None:
    (scan.directory / "a-stray-file").touch()
    for bad in (1, 2, 9999):
        (scan.directory / f"uterm-cap-{bad}.login").write_text("not json")
    assert await scan.run() == (1, 3)
