#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Tests for do/persistence.py — persist_lease and clear_lease module-level functions."""

from __future__ import annotations

import sqlite3
import time
from types import SimpleNamespace

from provide.uterm.cloudflare.bridge.hijack import HijackSession
from provide.uterm.cloudflare.do.persistence import clear_lease, persist_lease, schedule_alarm
from provide.uterm.cloudflare.state.store import LeaseRecord, SqliteStateStore


def _make_store() -> SqliteStateStore:
    conn = sqlite3.connect(":memory:")
    store = SqliteStateStore(conn.execute)
    store.migrate()
    return store


def _make_session(lease_s: float = 60.0) -> HijackSession:
    return HijackSession(
        hijack_id="test-hid",
        owner="test-owner",
        lease_expires_at=time.time() + lease_s,
    )


# ---------------------------------------------------------------------------
# persist_lease — happy paths
# ---------------------------------------------------------------------------


class TestPersistLease:
    def test_persist_lease_saves_to_store(self) -> None:
        """persist_lease writes a LeaseRecord to the store."""
        store = _make_store()
        session = _make_session()

        persist_lease(store, "w1", session, LeaseRecord)

        row = store.load_session("w1")
        assert row is not None, "Session should be saved after persist_lease"
        assert row.get("hijack_id") == "test-hid", f"Unexpected hijack_id: {row.get('hijack_id')}"
        assert row.get("owner") == "test-owner", f"Unexpected owner: {row.get('owner')}"

    def test_persist_lease_noop_when_session_is_none(self) -> None:
        """persist_lease does nothing when session is None."""
        store = _make_store()

        persist_lease(store, "w1", None, LeaseRecord)

        row = store.load_session("w1")
        assert row is None, "No session should be saved when session is None"


# ---------------------------------------------------------------------------
# clear_lease — happy paths
# ---------------------------------------------------------------------------


class TestClearLease:
    def test_clear_lease_removes_persisted_lease(self) -> None:
        """clear_lease removes the lease record from the store."""
        store = _make_store()
        session = _make_session()

        persist_lease(store, "w1", session, LeaseRecord)

        # Verify it was saved
        assert store.load_session("w1") is not None, "Lease should be saved before clear"

        clear_lease(store, "w1")

        row = store.load_session("w1")
        # After clearing, hijack_id should be gone
        assert row is None or row.get("hijack_id") is None, f"Lease should be cleared, got row={row}"

    def test_clear_lease_noop_when_no_existing_lease(self) -> None:
        """clear_lease does not raise when no lease exists for worker_id."""
        store = _make_store()

        # Should not raise even if no lease was set
        clear_lease(store, "nonexistent-worker")


def test_an_alarm_is_set_in_milliseconds_where_there_are_alarms() -> None:
    alarms: list[int] = []
    schedule_alarm(SimpleNamespace(storage=SimpleNamespace(setAlarm=alarms.append)), 12.5)
    for context in (SimpleNamespace(), SimpleNamespace(storage=SimpleNamespace())):
        schedule_alarm(context, 12.5)
    assert alarms == [12500]
