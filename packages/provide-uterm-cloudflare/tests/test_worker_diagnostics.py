#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Exercise Worker diagnostics with the local Python entrypoint and in-memory doubles."""

from __future__ import annotations

import json
import runpy
import sys
from pathlib import Path
from types import ModuleType, SimpleNamespace
from unittest.mock import AsyncMock, MagicMock, patch

import pytest
from provide.uterm.cloudflare import cf_types, config
from provide.uterm.cloudflare.api import _pam
from provide.uterm.cloudflare.do import session_runtime
from provide.uterm.cloudflare.do.session_runtime import io
from provide.uterm.cloudflare.entry import fallback_stubs
from provide.uterm.cloudflare.entry import registry as entry
from provide.uterm.cloudflare.state import registry

_CONTRACT = next(p for d in Path(__file__).resolve().parents if (p := d / "spec/hosted_diagnostics.json").is_file())
_CASE = json.loads(_CONTRACT.read_text(encoding="utf-8"))
_MARKER = _CASE["marker"]
_DETAIL = _CASE["error_detail"]


def _diagnostic(logger: MagicMock) -> str:
    """Check the raw arguments before the SDK or its formatter can hide them."""
    [event] = logger.mock_calls
    fields = repr(event)
    assert _MARKER not in fields
    assert _DETAIL not in fields
    return fields


async def test_import_fallback_reports_only_the_failure_class(monkeypatch: pytest.MonkeyPatch) -> None:
    class MissingDependency(ModuleType):
        def __getattr__(self, name: str) -> object:
            if name != "JwtValidationError":
                raise AttributeError(name)
            raise ImportError(f"{_DETAIL}: {_MARKER}")

    # Exercise the validation fallback without replacing the installed entrypoint.
    with monkeypatch.context() as imports:
        imports.setattr(sys, "path", sys.path.copy())
        imports.setitem(sys.modules, "workers", cf_types)
        imports.setitem(sys.modules, "config", config)
        imports.setitem(sys.modules, "do.session_runtime", session_runtime)
        for name in ("provide.uterm.cloudflare.auth.jwt", "auth.jwt"):
            imports.setitem(sys.modules, name, MissingDependency(name))
        bootstrap = runpy.run_path(fallback_stubs.__file__)

    monkeypatch.setattr(entry, "_import_error", bootstrap["_import_error"])
    monkeypatch.setattr(entry, "CloudflareConfig", MagicMock())
    response = SimpleNamespace(status=101)
    monkeypatch.setattr(entry, "_route_request", AsyncMock(return_value=response))
    worker = entry.Default(SimpleNamespace())
    with patch.object(entry, "logger") as logger:
        assert await worker.fetch(object()) is response
        assert await worker.fetch(object()) is response
    logger.error.assert_called_once()
    fields = _diagnostic(logger)
    assert "import_fallback" in fields.lower()
    assert "ImportError" in fields
    assert "Traceback" not in fields
    assert bootstrap["_import_error"] == "ImportError"


async def test_rejected_content_type_keeps_header_parameters_private() -> None:
    request = SimpleNamespace(headers={"Content-Type": f"text/plain; name={_MARKER}"}, text=AsyncMock())
    with patch.object(io, "logger") as logger:
        assert await io._SessionRuntimeIoMixin().request_json(request) == {}
    request.text.assert_not_awaited()
    logger.warning.assert_called_once()
    assert "request_json" in _diagnostic(logger)


async def test_login_notification_keeps_the_derived_session_name_private() -> None:
    session_id = f"pam-{_MARKER}-tty"
    login = {"session_id": session_id}
    request, env = object(), object()
    with (
        patch.object(_pam, "logger") as logger,
        patch.object(_pam, "ask_the_session", side_effect=RuntimeError(_DETAIL)) as notify,
    ):
        assert not await _pam._told(request, env, login)
    notify.assert_awaited_once_with(request, env, session_id, "login", login)
    logger.warning.assert_called_once()
    assert "RuntimeError" in _diagnostic(logger)


@pytest.mark.parametrize("operation", ["put", "read_before_write", "get", "delete", "list_entry"])
async def test_registry_failure_keeps_the_key_private(operation: str) -> None:
    key = f"session:{_MARKER}"
    failure = RuntimeError(_DETAIL)
    kv = SimpleNamespace(
        get=AsyncMock(side_effect=failure),
        put=AsyncMock(side_effect=failure),
        delete=AsyncMock(side_effect=failure),
        list=AsyncMock(return_value=SimpleNamespace(keys=[SimpleNamespace(name=key)])),
    )
    env = SimpleNamespace(SESSION_REGISTRY=kv)
    with patch.object(registry, "logger") as logger:
        if operation == "put":
            kv.get = AsyncMock(return_value="{}")
            assert not await registry.update_kv_session(env, _MARKER, connected=True)
            assert kv.put.await_args.args[0] == key
        elif operation == "read_before_write":
            assert not await registry.update_kv_session(env, _MARKER, connected=True)
            kv.put.assert_not_awaited()
        elif operation == "get":
            assert await registry.get_kv_session(env, _MARKER) is None
        elif operation == "delete":
            await registry.delete_kv_session(env, _MARKER)
            kv.delete.assert_awaited_once_with(key)
        else:
            assert await registry.list_kv_sessions(env) == []
        if operation != "delete":
            kv.get.assert_awaited_once_with(key)
    fields = _diagnostic(logger)
    assert "RuntimeError" in fields
    assert "kv" in fields
