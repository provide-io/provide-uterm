#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Check diagnostic arguments before they reach the telemetry SDK."""

from __future__ import annotations

import asyncio
import json
from pathlib import Path
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from provide.uterm.pty import pam_listener
from provide.uterm.server import (
    auth,
    capture_adopt,
    capture_state,
    dev_idp,
    pam_integration,
    pam_owner_hook,
    pam_tunnel,
)
from provide.uterm.server.bridge.routes import websockets_browser
from provide.uterm.server.models import AuthConfig, PamConfig, ServerConfig

from .capture_state_helpers import definition, store

_CONTRACT = next(p for d in Path(__file__).resolve().parents if (p := d / "spec/hosted_diagnostics.json").is_file())
_CASE = json.loads(_CONTRACT.read_text(encoding="utf-8"))
_MARKER = _CASE["marker"]
_DETAIL = _CASE["error_detail"]
_PID = 19873


def _check_events(logger: MagicMock, *events: str) -> None:
    fields = repr(logger.mock_calls)
    for event in events:
        assert event in fields
    assert _MARKER not in fields
    assert _DETAIL not in fields
    assert str(_PID) not in fields


async def test_resume_failure_keeps_the_task_exception_private() -> None:
    error = RuntimeError(_DETAIL)
    hub = MagicMock(_background_tasks=set(), send_worker_if_unowned=AsyncMock(side_effect=error))
    with patch.object(websockets_browser, "logger") as logger:
        websockets_browser.resume_worker_on_disconnect(hub, _MARKER)
        assert await asyncio.gather(*hub._background_tasks, return_exceptions=True) == [error]
    assert not hub._background_tasks
    logger.warning.assert_called_once()
    _check_events(logger, "ws_disconnect_resume_failed", "RuntimeError")


def test_rejected_source_is_audited_without_publishing_the_proxy_list() -> None:
    source = "192.0.2.203"
    connection = MagicMock(headers={}, cookies={}, client=MagicMock(host=source))
    provider = auth.LocalIdentityProvider(AuthConfig(mode="header", trusted_proxy_ips=[_CASE["proxy"]]))
    with patch.object(auth, "audit_event") as audit, patch.object(auth, "logger") as logger:
        principal = provider.resolve_principal_sync(connection)
    assert principal.subject_id == "anonymous"
    audit.assert_called_once_with(
        "auth.failure", detail={"method": "header", "reason": "untrusted_source", "source_ip": source}
    )
    logger.warning.assert_called_once_with("header_auth_rejected_untrusted_source")


def test_dev_idp_keeps_path_and_claims_out_of_the_issuance_event(tmp_path: Path) -> None:
    target = tmp_path / f"token-{_MARKER}"
    with (
        patch.object(dev_idp, "logger") as logger,
        patch.object(dev_idp, "write_private") as write,
        patch.object(dev_idp, "secrets") as randomness,
        patch("jwt.encode", return_value=f"issued-{_MARKER}") as encode,
    ):
        randomness.token_urlsafe.return_value = "x" * 48
        issued = dev_idp.setup_dev_idp(
            AuthConfig(mode="dev_token"), token_path=target, subject=f"user-{_MARKER}", roles=(f"role-{_MARKER}",)
        )
    write.assert_called_once_with(target, issued)
    assert encode.call_args.args[0]["sub"] == f"user-{_MARKER}"
    logger.info.assert_called_once()
    _check_events(logger, "dev_idp_token_issued")


@pytest.mark.parametrize("failure", [False, True])
async def test_login_events_keep_identity_and_derived_session_ids_private(failure: bool) -> None:
    config = ServerConfig(pam=PamConfig(notify_socket=f"/{_MARKER}/notify", auto_session=True))
    listener = MagicMock(start=AsyncMock(), stop=AsyncMock())
    registry = MagicMock(
        create_session=AsyncMock(side_effect=RuntimeError(_DETAIL) if failure else None),
        delete_session=AsyncMock(side_effect=RuntimeError(_DETAIL) if failure else None),
    )
    with (
        patch.object(pam_listener, "PamNotifyListener", return_value=listener),
        patch.object(pam_integration, "logger") as logger,
    ):
        task = asyncio.create_task(pam_integration.run_pam_integration(config, registry))
        try:
            await asyncio.sleep(0)
            handle = listener.start.await_args.args[0]
            await handle(pam_listener.PamEvent("open", _MARKER, f"/dev/{_MARKER}", _PID))
            await handle(pam_listener.PamEvent("close", _MARKER, f"/dev/{_MARKER}", _PID))
        finally:
            task.cancel()
            await task
    listener.stop.assert_awaited_once()
    payload = registry.create_session.await_args.args[0]
    assert payload["connector_config"]["username"] == _MARKER
    assert _MARKER in payload["session_id"]
    registry.delete_session.assert_awaited_once_with(payload["session_id"])
    if failure:
        _check_events(logger, "pam_event", "pam_session_create_failed", "pam_session_delete_failed", "RuntimeError")
    else:
        _check_events(logger, "pam_event", "pam_session_created", "pam_session_deleted")


async def test_capture_owner_is_applied_privately() -> None:
    login = pam_listener.PamEvent("open", _MARKER, "tty", _PID)
    answer = pam_owner_hook.HookAnswer(owner=f"owner-{_MARKER}", visibility=None)
    session_id = pam_integration._session_id(login)
    registry = MagicMock(update_session=AsyncMock())
    with (
        patch.object(pam_owner_hook, "call_capture_owner_hook", AsyncMock(return_value=answer)),
        patch.object(pam_integration, "logger") as logger,
    ):
        await pam_integration._resolve_owner_via_hook(login, PamConfig(), registry, session_id)
    registry.update_session.assert_awaited_once_with(session_id, {"owner": answer.owner}, allow_owner_change=True)
    _check_events(logger, "pam_capture_owner_hook_resolved")


@pytest.mark.parametrize("unavailable", [False, True])
def test_capture_refusal_keeps_both_socket_paths_private(tmp_path: Path, unavailable: bool) -> None:
    config = PamConfig(capture_socket_dir=str(tmp_path / f"trusted-{_MARKER}"))
    target = str(tmp_path / f"outside-{_MARKER}")
    with (
        patch.object(pam_integration, "Path", wraps=Path) as path,
        patch.object(pam_integration, "logger") as logger,
    ):
        if unavailable:
            path.side_effect = OSError(_DETAIL)
        assert not pam_integration.capture_socket_allowed(target, config)
    logger.warning.assert_called_once()
    _check_events(logger, "pam_capture_socket_confined")


@pytest.mark.parametrize("failure", [False, True])
async def test_adoption_keeps_the_login_record_private(tmp_path: Path, failure: bool) -> None:
    record = {
        "event": "open",
        "username": _MARKER,
        "pid": _PID,
        "mode": "capture",
        "start_ticks": 987,
        "capture_socket": f"{tmp_path}/uterm-cap-{_PID}.sock",
    }
    registry = MagicMock(get_definition=AsyncMock(return_value=None))
    records = [(_PID, json.dumps(record).encode())]
    with (
        patch.object(capture_adopt, "_read_records", return_value=(records, 0)),
        patch.object(capture_adopt, "logger") as logger,
        patch.object(pam_integration, "_process_start_ticks", return_value=987),
        patch.object(
            pam_integration, "_on_open", return_value=True, side_effect=RuntimeError(_DETAIL) if failure else None
        ),
    ):
        config = PamConfig(mode="capture", capture_socket_dir=str(tmp_path))
        result = await capture_adopt.scan_login_records(config, registry)
    assert result == ((0, 1) if failure else (1, 0))
    registry.get_definition.assert_awaited_once_with(f"pam-{_MARKER}-capture-{_PID}-987")
    _check_events(logger, "pam_capture_adopt_failed" if failure else "pam_capture_adopted")


async def test_relay_diagnostics_keep_the_login_name_private() -> None:
    client = AsyncMock()
    client.recv.side_effect = RuntimeError(_DETAIL)
    hub = MagicMock(max_ws_message_bytes=1024, resume_store=None, ws_idle_timeout_s=0)
    hub.register_browser = AsyncMock(return_value={"worker_online": False})
    hub.cleanup_browser_disconnect = AsyncMock()
    hub.prune_if_idle = AsyncMock()
    session_id = f"pam-{_MARKER}-tty"
    with (
        patch.object(pam_tunnel, "TunnelClient", return_value=client),
        patch.object(pam_tunnel, "logger") as logger,
    ):
        bridge = pam_tunnel.PamTunnelBridge("wss://example.invalid", _MARKER, hub, session_id, writable=False)
        await bridge.start()
        try:
            assert bridge._typing is not None
            await bridge._typing
        finally:
            await bridge.stop()
    hub.prune_if_idle.assert_awaited_once_with(session_id)
    _check_events(logger, "pam_tunnel_started", "pam_tunnel_ended", "RuntimeError")


async def test_capture_persistence_failures_keep_the_login_private(tmp_path: Path) -> None:
    session = definition(f"pam-{_MARKER}-capture-{_PID}-987")
    captures = store(tmp_path)
    keeper = captures.keeper(session)
    assert keeper is not None
    connector = MagicMock(get_snapshot=AsyncMock(side_effect=RuntimeError(_DETAIL)))
    with (
        patch.object(capture_state, "logger") as logger,
        patch.object(captures, "_write", side_effect=OSError(_DETAIL)),
    ):
        await captures.save_definition(session.session_id)
        await keeper.save_now(connector)
    _check_events(logger, "capture_state_write_failed", "OSError", "capture_state_screen_failed", "RuntimeError")


@pytest.mark.parametrize(
    ("allowed", "alive", "event"),
    [
        (False, True, "capture_state_restore_refused"),
        (True, False, "capture_state_login_gone"),
        (True, True, "capture_state_restored"),
    ],
)
async def test_capture_restore_keeps_the_login_private(allowed: bool, alive: bool, event: str) -> None:
    session = definition(f"pam-{_MARKER}-capture-{_PID}-987")
    record = capture_state.CaptureRecord(definition=session, recording_instance="instance")
    registry = MagicMock(adopt_restored=AsyncMock(return_value=True))
    captures = MagicMock(persist=True, end_record=AsyncMock())
    captures.load_live.return_value = [record]
    with (
        patch.object(capture_state, "logger") as logger,
        patch.object(capture_state, "login_is_alive", return_value=alive),
    ):
        await capture_state.restore_capture_sessions(registry, captures, lambda _socket: allowed)
    if allowed and alive:
        registry.adopt_restored.assert_awaited_once_with(record)
    else:
        captures.end_record.assert_awaited_once_with(record)
    _check_events(logger, event)
