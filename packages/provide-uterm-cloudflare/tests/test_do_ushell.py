#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for provide.uterm.cloudflare.do.ushell — CF ushell adapter."""

from __future__ import annotations

import sys
from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock, patch

# ---------------------------------------------------------------------------
# _load_connector
# ---------------------------------------------------------------------------


def test_load_connector_import_error():
    """When UshellConnector cannot be imported, returns None."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    # Block both shell modules so the ImportError branch is exercised.
    orig_connector = sys.modules.get("provide.uterm.shell.terminal._connector")
    orig_commands = sys.modules.get("provide.uterm.shell._commands")
    sys.modules["provide.uterm.shell.terminal._connector"] = None  # type: ignore[assignment]
    sys.modules["provide.uterm.shell._commands"] = None  # type: ignore[assignment]
    # Reset module-level sentinel so the branch runs fresh.
    prev_error = ushell_mod._IMPORT_ERROR
    ushell_mod._IMPORT_ERROR = None
    try:
        result = ushell_mod._load_connector("ushell-x", SimpleNamespace(), storage=None)
        assert result is None
        assert ushell_mod._IMPORT_ERROR is not None
    finally:
        ushell_mod._IMPORT_ERROR = prev_error
        if orig_connector is None:
            sys.modules.pop("provide.uterm.shell.terminal._connector", None)
        else:
            sys.modules["provide.uterm.shell.terminal._connector"] = orig_connector
        if orig_commands is None:
            sys.modules.pop("provide.uterm.shell._commands", None)
        else:
            sys.modules["provide.uterm.shell._commands"] = orig_commands


def test_load_connector_success_with_list_kv_sessions():
    """Happy path: UshellConnector created with list_kv_sessions in ctx."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    env = SimpleNamespace(SESSION_REGISTRY=MagicMock())
    connector = ushell_mod._load_connector("ushell-123", env, storage=None)
    assert connector is not None
    assert "list_kv_sessions" in connector._dispatcher._ctx


def test_load_connector_with_storage():
    """Storage is wired into ctx when provided."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    storage = MagicMock()
    env = SimpleNamespace()
    connector = ushell_mod._load_connector("ushell-s", env, storage=storage)
    assert connector is not None
    assert connector._dispatcher._ctx.get("storage") is storage


def test_load_connector_without_storage():
    """Storage key absent from ctx when storage=None."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    env = SimpleNamespace()
    connector = ushell_mod._load_connector("ushell-s", env, storage=None)
    assert connector is not None
    assert "storage" not in connector._dispatcher._ctx


async def test_load_connector_primary_list_kv_sessions_callable():
    """The _list_sessions closure actually calls list_kv_sessions(env)."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    fake_lks = AsyncMock(return_value=[{"id": "s1"}])
    env = SimpleNamespace(SESSION_REGISTRY=MagicMock())

    with patch("provide.uterm.cloudflare.state.registry.list_kv_sessions", fake_lks):
        connector = ushell_mod._load_connector("ushell-call", env, storage=None)
        assert connector is not None
        fn = connector._dispatcher._ctx["list_kv_sessions"]
        result = await fn()
    assert result == [{"id": "s1"}]
    fake_lks.assert_called_once_with(env)


def test_load_connector_fallback_import_path():
    """Falls back to state.registry when primary import fails."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    # Block the primary import path.
    fake_lks = AsyncMock(return_value=[])
    fake_state_registry = MagicMock()
    fake_state_registry.list_kv_sessions = fake_lks

    orig = sys.modules.get("provide.uterm.cloudflare.state.registry")
    sys.modules["provide.uterm.cloudflare.state.registry"] = None  # type: ignore[assignment]
    sys.modules["state.registry"] = fake_state_registry
    try:
        env = SimpleNamespace()
        connector = ushell_mod._load_connector("ushell-fb", env, storage=None)
        assert connector is not None
        assert "list_kv_sessions" in connector._dispatcher._ctx
    finally:
        if orig is None:
            sys.modules.pop("provide.uterm.cloudflare.state.registry", None)
        else:
            sys.modules["provide.uterm.cloudflare.state.registry"] = orig
        sys.modules.pop("state.registry", None)


async def test_load_connector_fallback_list_kv_sessions_callable():
    """The fallback _list_sessions2 closure actually calls _lks(env)."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    fake_lks = AsyncMock(return_value=[{"id": "s2"}])
    fake_state_registry = MagicMock()
    fake_state_registry.list_kv_sessions = fake_lks

    orig = sys.modules.get("provide.uterm.cloudflare.state.registry")
    sys.modules["provide.uterm.cloudflare.state.registry"] = None  # type: ignore[assignment]
    sys.modules["state.registry"] = fake_state_registry
    try:
        env = SimpleNamespace()
        connector = ushell_mod._load_connector("ushell-fbc", env, storage=None)
        assert connector is not None
        fn = connector._dispatcher._ctx["list_kv_sessions"]
        result = await fn()
    finally:
        if orig is None:
            sys.modules.pop("provide.uterm.cloudflare.state.registry", None)
        else:
            sys.modules["provide.uterm.cloudflare.state.registry"] = orig
        sys.modules.pop("state.registry", None)

    assert result == [{"id": "s2"}]
    fake_lks.assert_called_once_with(env)


def test_load_connector_both_imports_fail():
    """No list_kv_sessions in ctx when both import paths fail."""
    from provide.uterm.cloudflare.do import ushell as ushell_mod

    orig_primary = sys.modules.get("provide.uterm.cloudflare.state.registry")
    orig_fallback = sys.modules.get("state.registry")
    sys.modules["provide.uterm.cloudflare.state.registry"] = None  # type: ignore[assignment]
    sys.modules["state.registry"] = None  # type: ignore[assignment]
    try:
        env = SimpleNamespace()
        connector = ushell_mod._load_connector("ushell-nolks", env, storage=None)
        assert connector is not None
        assert "list_kv_sessions" not in connector._dispatcher._ctx
    finally:
        if orig_primary is None:
            sys.modules.pop("provide.uterm.cloudflare.state.registry", None)
        else:
            sys.modules["provide.uterm.cloudflare.state.registry"] = orig_primary
        if orig_fallback is None:
            sys.modules.pop("state.registry", None)
        else:
            sys.modules["state.registry"] = orig_fallback
