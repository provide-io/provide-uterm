#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Only the outcome of a listener or capture operation belongs in diagnostics."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from unittest.mock import AsyncMock, Mock, call, patch

from provide.uterm.pty import capture_connector, pam_listener
from provide.uterm.pty.capture import CHANNEL_INPUT, CaptureFrame


def _marker() -> str:
    spec = Path(__file__).resolve().parents[4] / "spec" / "hosted_diagnostics.json"
    return json.loads(spec.read_text(encoding="utf-8"))["marker"]


async def test_listener_reports_lifecycle_and_refusal_without_path_or_peer_ids(tmp_path: Path) -> None:
    listener = pam_listener.PamNotifyListener(str(tmp_path / _marker()), require_peer_uids=[101])
    writer = Mock(spec=asyncio.StreamWriter)
    server = Mock(spec=asyncio.Server)
    with (
        patch.object(pam_listener, "logger") as log,
        patch.object(pam_listener, "bind_with_mode"),
        patch.object(asyncio, "start_unix_server", return_value=server),
        patch.object(listener, "_peer_euid", return_value=202),
    ):
        await listener.start(AsyncMock())
        await listener._handle_connection(asyncio.StreamReader(), writer)
        await listener.stop()

    writer.close.assert_called_once_with()
    assert log.info.call_args_list == [call("pam_notify_listener started"), call("pam_notify_listener stopped")]
    log.debug.assert_called_once_with("pam_notify peer", uid_available=True)
    log.warning.assert_called_once_with("pam_notify rejected connection", reason="peer_not_allowed")


async def test_capture_diagnostics_only_name_the_refusal_reason() -> None:
    path = f"/{_marker()}/capture.sock"
    connector = capture_connector.CaptureConnector("pam-fixture-capture-1234-9", "capture", {"socket_path": path})
    frames = Mock()
    frames.read_nowait.side_effect = [
        CaptureFrame(CHANNEL_INPUT, f"/{_marker()}/different.sock".encode()),
        CaptureFrame(CHANNEL_INPUT, capture_connector._expected_stdin_socket_path(path).encode(), peer_pid=202),
        None,
    ]
    connector._capture = frames
    connector._connected = True
    with (
        patch.object(capture_connector, "logger") as log,
        patch.object(capture_connector, "_is_descendant_of", return_value=False),
    ):
        await connector.poll_messages()

    assert connector._stdin_socket_path is None
    assert log.warning.call_args_list == [
        call("capture_input_refused reason=path"),
        call("capture_input_refused reason=peer_mismatch"),
    ]
