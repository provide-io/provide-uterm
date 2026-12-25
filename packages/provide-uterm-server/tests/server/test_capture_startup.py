#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Login adoption as the server starts, and what the server says it can do."""

from __future__ import annotations

from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest

from provide.uterm.server import capture_adopt, create_server_app, default_server_config, pam_integration
from provide.uterm.server.app import factory_impl
from provide.uterm.server.routes.health import server_features

PROXY = "http://proxy.example:3128"


async def _start(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, scan: AsyncMock, mode: str = "capture") -> MagicMock:
    logger = MagicMock()
    monkeypatch.setattr(factory_impl, "logger", logger)
    monkeypatch.setattr(capture_adopt, "scan_login_records", scan)
    listener = AsyncMock()
    monkeypatch.setattr(pam_integration, "run_pam_integration", listener)
    config = default_server_config()
    config.recording.directory = tmp_path
    config.pam.mode = mode  # type: ignore[assignment]
    config.security.egress_proxy_url = PROXY
    app = create_server_app(config, api_only=True)
    async with app.router.lifespan_context(app):
        assert app.state.uterm_ready
        if scan.await_count:
            # What the scan finds, the listener has to know of: it hears the close.
            listener.assert_called_once()
            given = listener.call_args.kwargs
            assert isinstance(given["logins"], pam_integration.OpenLogins)
            scan.assert_awaited_once_with(config.pam, app.state.uterm_registry, egress_proxy_url=PROXY, **given)
            assert scan.await_args is not None
            assert scan.await_args.kwargs["logins"] is given["logins"]
            before = app.state.uterm_metrics["pam_capture_owner_hook_failed_total"]
            given["on_metric"]("pam_capture_owner_hook_failed_total", 1)
            assert app.state.uterm_metrics["pam_capture_owner_hook_failed_total"] == before + 1
    return logger


@pytest.mark.parametrize("found", [(2, 0), (0, 1)])
async def test_capture_mode_adopts_logins_at_startup(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, found: tuple[int, int]
) -> None:
    logger = await _start(tmp_path, monkeypatch, AsyncMock(return_value=found))
    logger.info.assert_any_call("capture_sessions_adopted adopted=%s skipped=%s", *found)


async def test_nothing_found_is_not_reported(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    scan = AsyncMock(return_value=(0, 0))
    logger = await _start(tmp_path, monkeypatch, scan)
    scan.assert_awaited_once()
    assert not [c for c in logger.info.mock_calls if "capture_sessions_adopted" in str(c)]


async def test_notify_mode_has_no_logins_to_adopt(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    scan = AsyncMock()
    await _start(tmp_path, monkeypatch, scan, mode="notify")
    scan.assert_not_awaited()


async def test_a_failed_scan_does_not_stop_the_server(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    logger = await _start(tmp_path, monkeypatch, AsyncMock(side_effect=RuntimeError("no")))
    logger.error.assert_any_call("capture_sessions_adopt_failed", exc_info=True)


@pytest.mark.parametrize(
    ("owner", "named"),
    [("pam_user", ["sessions.capture.owner.pam_user"]), ("hook", ["sessions.capture.owner.hook"]), ("none", [])],
)
def test_the_features_name_where_an_owner_comes_from(owner: str, named: list[Any]) -> None:
    config = default_server_config()
    config.pam.mode = "capture"
    config.pam.capture_owner = owner  # type: ignore[assignment]
    features = server_features(config)
    assert [f for f in features if f.startswith("sessions.capture.owner")] == named
    assert features[-2:] == ["capture.input", "sessions.capture.adopt"]
