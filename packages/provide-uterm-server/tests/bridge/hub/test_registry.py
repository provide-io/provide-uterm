#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Unit tests for the :class:`WorkerRegistry` service.

These exercises target the explicit accessor surface that the hub
mixins do not yet use directly — they will be the primary API as the
remaining phases of the refactor migrate call sites off the raw
``_workers`` dict.
"""

from __future__ import annotations

from typing import Any
from unittest.mock import MagicMock

import pytest

from provide.uterm.server.bridge.hub import registry
from provide.uterm.server.bridge.hub.registry import WorkerRegistry
from provide.uterm.server.bridge.models import WorkerTermState
from provide.uterm.server.gui_session import MemoryGraphicalSession


def _state() -> WorkerTermState:
    return WorkerTermState()


def test_registry_starts_empty() -> None:
    r = WorkerRegistry()
    assert len(r) == 0
    assert r.get("nope") is None
    assert not r.contains("nope")
    assert "nope" not in r
    assert r.all() == []
    assert r.keys() == []
    assert r.items() == []
    assert list(iter(r)) == []


def test_registry_put_get_pop_roundtrip() -> None:
    r = WorkerRegistry()
    st = _state()
    r.put("w1", st)
    assert r.get("w1") is st
    assert r.contains("w1")
    assert "w1" in r
    assert len(r) == 1
    assert r.keys() == ["w1"]
    assert r.all() == [st]
    assert r.items() == [("w1", st)]
    assert list(iter(r)) == ["w1"]
    popped = r.pop("w1")
    assert popped is st
    assert r.get("w1") is None
    absent = r.pop("w1")
    assert absent is None  # absent -> None


def test_registry_setdefault_keeps_existing() -> None:
    r = WorkerRegistry()
    first = _state()
    second = _state()
    kept = r.setdefault("w1", first)
    assert kept is first
    kept_again = r.setdefault("w1", second)
    assert kept_again is first  # not replaced
    assert r.get("w1") is first


def test_registry_discard_returns_truth() -> None:
    r = WorkerRegistry()
    r.put("w1", _state())
    assert r.discard("w1") is True
    assert r.discard("w1") is False


def test_registry_require_raises_on_missing() -> None:
    r = WorkerRegistry()
    st = _state()
    r.put("w1", st)
    assert r.require("w1") is st
    with pytest.raises(KeyError) as excinfo:
        r.require("missing")
    # The KeyError names the missing worker (pins KeyError(worker_id) vs KeyError(None)).
    assert excinfo.value.args == ("missing",)


# -- Graphical consoles -----------------------------------------------------


@pytest.mark.parametrize("how", ["pop", "discard", "end_session"])
def test_a_console_is_closed_with_its_session(how: str) -> None:
    """The server holds a connection to it, and a thread that reads from it."""
    registry = WorkerRegistry()
    console, others = MagicMock(), MagicMock()
    state = WorkerTermState(graphical_session=console)
    registry.put("w1", state)
    registry.put("w2", WorkerTermState(graphical_session=others))
    getattr(registry, how)("w1")
    console.close.assert_called_once_with()
    assert state.graphical_session is None
    others.close.assert_not_called()


def test_a_deleted_session_keeps_who_is_at_its_terminal() -> None:
    registry = WorkerRegistry()
    state = WorkerTermState()
    registry.put("w1", state)
    registry.end_session("w1")
    assert registry.get("w1") is state


@pytest.mark.parametrize("console", [MemoryGraphicalSession(1, 1), MagicMock(close=MagicMock(side_effect=OSError))])
def test_a_console_that_cannot_be_closed_is_let_go_of(console: Any) -> None:
    registry = WorkerRegistry()
    state = WorkerTermState(graphical_session=console)
    registry.put("w1", state)
    registry.end_session("w1")
    assert state.graphical_session is None


def test_whoever_waits_for_the_end_of_a_session_is_told() -> None:
    registry = WorkerRegistry()
    first, second, others = MagicMock(), MagicMock(), MagicMock()
    with registry.until_session_ends("w2", others), registry.until_session_ends("w1", first):
        with registry.until_session_ends("w1", second):
            registry.end_session("w1")
        registry.end_session("w1")
    registry.end_session("w1")
    assert (first.call_count, second.call_count, others.call_count) == (2, 1, 0)
    assert not registry._ends


def test_whoever_waits_is_forgotten_when_he_fails() -> None:
    registry = WorkerRegistry()
    end = MagicMock()
    with pytest.raises(ValueError, match="broken"), registry.until_session_ends("w1", end):
        raise ValueError("broken")
    registry.end_session("w1")
    end.assert_not_called()


def test_the_log_says_why_a_console_could_not_be_closed(monkeypatch: pytest.MonkeyPatch) -> None:
    said = MagicMock()
    monkeypatch.setattr(registry, "logger", said)
    registry.close_console(WorkerTermState(graphical_session=MagicMock(close=MagicMock(side_effect=OSError))))
    said.debug.assert_called_once_with("graphical_console_close_failed", exc_info=True)
