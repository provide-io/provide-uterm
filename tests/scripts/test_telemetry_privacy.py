#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Observe the installed SDK in a process without pytest's logging plugins."""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

_PROBE = """
import asyncio
import io
import sys
from pathlib import Path
from unittest.mock import patch

async def main(case):
    marker = "private-fixture-value"
    if case == "manager":
        from unittest.mock import AsyncMock
        from provide.uterm.manager.ext import WebhookAgentSpawnPolicyGate
        from provide.uterm.manager.foreign_pages import ForeignPageGate
        marker, path = sys.argv[2:]
        send = AsyncMock()
        gate = ForeignPageGate(AsyncMock(), allowed_origins=[], only_this_machine=False)
        await gate({"type": "http", "path": path, "headers": [(b"origin", b"null")]}, AsyncMock(), send)
        assert send.await_args_list[0].args[0]["status"] == 403
        policy = WebhookAgentSpawnPolicyGate("https://policy.invalid" + path)
        with patch("provide.uterm.manager.ext._http.send_checked", side_effect=TimeoutError(marker)):
            assert not await policy.intercept_spawn(marker, path, {})
    elif case == "sweep":
        from types import SimpleNamespace
        from unittest.mock import AsyncMock
        from provide.uterm.server.app import factory_sweeps
        marker = sys.argv[2]
        directory = Path(marker)
        directory.mkdir()
        (directory / "old.jsonl").touch()
        (directory / "busy.jsonl").mkdir()
        recording = SimpleNamespace(directory=directory, retention_s=1, store_type="local")
        registry = AsyncMock()
        registry.list_sessions_with_definitions.return_value = []
        clock = SimpleNamespace(time=lambda: directory.stat().st_mtime + 120)
        sleep = AsyncMock(side_effect=[None, asyncio.CancelledError])
        with patch.object(factory_sweeps, "time", clock), patch.object(factory_sweeps, "asyncio", SimpleNamespace(sleep=sleep)):
            try:
                await factory_sweeps.sweep_expired_recordings(config=SimpleNamespace(recording=recording), registry=registry)
            except asyncio.CancelledError:
                pass
        assert sorted(directory.iterdir()) == [directory / "busy.jsonl"]
    elif case == "replay":
        from provide.uterm.replay.viewer import replay_log
        path = Path(marker)
        path.write_text("incomplete", encoding="utf-8")
        replay_log(path, output=io.StringIO())
    elif case == "file":
        from provide.uterm.file_io import keep_to_owner
        with patch.object(Path, "stat", side_effect=PermissionError(marker)):
            keep_to_owner(Path(marker))
    elif case == "pam":
        from provide.uterm.pty.pam_listener import _parse_event
        for text in (marker, '["' + marker + '"]', '{"event":"' + marker + '"}'):
            assert _parse_event(text.encode()) is None
    elif case == "client":
        import httpx2
        from provide.uterm.client.hijack import HijackClient
        def refuse(request):
            return httpx2.Response(403, json={"detail": marker})
        async with HijackClient("https://server.invalid", transport=httpx2.MockTransport(refuse)) as client:
            assert await client._request("GET", "/" + marker) == (False, {"detail": marker})

asyncio.run(main(sys.argv[1]))
"""


@pytest.mark.parametrize(
    ("case", "event"),
    [
        ("manager", "manager"),
        ("sweep", "recording_retention_sweep"),
        ("replay", "replay_log"),
        ("file", "others_may_use_private_file"),
        ("pam", "pam_notify_listener"),
        ("client", "HijackClient"),
    ],
)
def test_diagnostic_keeps_the_event_private_fields_stay_local(tmp_path: Path, case: str, event: str) -> None:
    fixture = {}
    if case in {"manager", "sweep"}:
        path = Path(__file__).resolve().parents[2] / f"spec/{case}_diagnostics.json"
        fixture = json.loads(path.read_text(encoding="utf-8"))
    result = subprocess.run(
        [sys.executable, "-c", _PROBE, case, fixture.get("marker", ""), fixture.get("path", "")],
        env={
            "HOME": str(tmp_path),
            "XDG_CACHE_HOME": str(tmp_path),
            "XDG_CONFIG_HOME": str(tmp_path),
            "UTERM_DEV_TOKEN_PATH": str(tmp_path / "token"),
            "PATH": os.defpath,
            "PYTHONPATH": os.pathsep.join(sys.path),
            "PROVIDE_CONSENT_LEVEL": "full",
            "PROVIDE_SAMPLING_LOGS_RATE": "1",
        },
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    assert result.stdout == ""
    if case == "sweep":
        assert all(name in result.stderr.split() for name in fixture["events"])
        assert fixture["marker"] not in result.stderr
        assert "busy.jsonl" not in result.stderr
    elif case == "manager":
        assert fixture["policy_event"] in result.stderr
        assert fixture["refusal_event"] in result.stderr
        assert fixture["marker"] not in result.stderr
        assert "policy.invalid" not in result.stderr
    else:
        assert event in result.stderr
    assert "private-fixture-value" not in result.stderr


@pytest.mark.asyncio
async def test_http_filter_is_scoped_to_the_call(caplog: pytest.LogCaptureFixture) -> None:
    import asyncio
    import logging

    from provide.uterm._http_logging import private_http_request

    started = asyncio.Event()
    done = asyncio.Event()
    http = logging.getLogger("httpx2")

    async def call() -> None:
        with pytest.raises(TimeoutError):
            async with private_http_request():
                started.set()
                await done.wait()
                http.warning("uterm private request")
                raise TimeoutError
        http.warning("host after timeout")

    async with asyncio.TaskGroup() as group:
        group.create_task(call())
        await started.wait()
        http.warning("concurrent host")
        done.set()
    assert "concurrent host" in caplog.text
    assert "host after timeout" in caplog.text
    assert "uterm private request" not in caplog.text
