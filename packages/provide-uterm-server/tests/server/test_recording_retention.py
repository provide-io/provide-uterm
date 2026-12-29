#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``recording.retention_s`` takes old recordings, and none that is still written."""

from __future__ import annotations

import asyncio
import os
import time
from pathlib import Path

import pytest

from provide.uterm.server.app import factory_sweeps
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.registry import SessionRegistry

_RETENTION_S = 3600


class _RoundEndError(Exception):
    """The sweep went round once."""


async def _sweep_once(monkeypatch: pytest.MonkeyPatch, directory: Path, states: dict[str, str]) -> set[str]:
    """What is left of *directory* after a sweep, with a session in each of *states*."""
    config = config_from_mapping(
        {
            "sessions": [{"session_id": name, "connector_type": "shell", "auto_start": False} for name in states],
            "recording": {"directory": str(directory), "retention_s": _RETENTION_S, "store_type": "local"},
        }
    )
    registry = SessionRegistry(
        config.sessions,
        hub=TermHub(),
        public_base_url="http://unused.example",
        recording=config.recording,
    )
    for status, definition in await registry.list_sessions_with_definitions():
        registry._runtime_for(definition)._state = states[status.session_id]  # type: ignore[assignment]

    rounds = iter([None])

    async def one_round(_delay: float) -> None:
        if next(rounds, _RoundEndError) is _RoundEndError:
            raise _RoundEndError

    monkeypatch.setattr(asyncio, "sleep", one_round)
    with pytest.raises(_RoundEndError):
        await factory_sweeps.sweep_expired_recordings(config=config, registry=registry)
    return {path.name for path in directory.iterdir()}


def _recording(directory: Path, name: str, *, age_s: float) -> None:
    path = directory / name
    path.write_text("{}\n", encoding="utf-8")
    written = time.time() - age_s
    os.utime(path, (written, written))


async def test_a_silent_session_keeps_its_recording(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """Its recorder holds the file open: deleted, it would be written to and never read."""
    states = {"silent": "running", "beginning": "starting", "retrying": "error", "ended": "stopped"}
    for name in [*states, "nobody"]:
        _recording(tmp_path, f"{name}.jsonl", age_s=_RETENTION_S * 2)
    _recording(tmp_path, "recent.jsonl", age_s=0)
    _recording(tmp_path, "other.txt", age_s=_RETENTION_S * 2)

    left = await _sweep_once(monkeypatch, tmp_path, states)

    assert left == {"silent.jsonl", "beginning.jsonl", "retrying.jsonl", "recent.jsonl", "other.txt"}


async def test_a_file_that_nobody_may_delete_stops_no_sweep(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    for name in ("a", "b"):
        _recording(tmp_path, f"{name}.jsonl", age_s=_RETENTION_S * 2)
    unlink = Path.unlink

    def refuse(self: Path, missing_ok: bool = False) -> None:
        if self.name == "a.jsonl":
            raise PermissionError(self)
        unlink(self, missing_ok=missing_ok)

    monkeypatch.setattr(Path, "unlink", refuse)
    assert await _sweep_once(monkeypatch, tmp_path, {}) == {"a.jsonl"}


async def test_a_recording_that_went_meanwhile_is_passed_over(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    _recording(tmp_path, "old.jsonl", age_s=_RETENTION_S * 2)
    (tmp_path / "gone.jsonl").symlink_to(tmp_path / "nowhere")
    assert await _sweep_once(monkeypatch, tmp_path, {}) == {"gone.jsonl"}
