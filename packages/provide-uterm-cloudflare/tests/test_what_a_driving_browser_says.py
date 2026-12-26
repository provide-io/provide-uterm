#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the page sends while somebody drives: that he is still there, and for the screen."""

from __future__ import annotations

import time
from typing import Any

import pytest
from cf_session_doubles import Edge, Socket, for_everybody, signed_in


async def _driving() -> tuple[Edge, Socket, Socket]:
    edge = Edge()
    worker, driver = await edge.worker(), await edge.browser()
    await edge.say(driver, {"type": "hijack_request"})
    assert [frame["action"] for frame in worker.take()] == ["pause"]
    driver.take()
    return edge, worker, driver


def _until(edge: Edge) -> float:
    active = edge.runtime.hijack.session
    assert active is not None
    return active.lease_expires_at


async def test_a_heartbeat_extends_the_lease() -> None:
    edge, _worker, driver = await _driving()
    watcher = await edge.browser(subject="another")
    watcher.take()
    edge.runtime.hijack.session.lease_expires_at = time.monotonic() + 5
    await edge.say(driver, {"type": "heartbeat"})
    assert _until(edge) > time.monotonic() + 50
    ack, state = driver.take()
    assert ack["type"] == "heartbeat_ack"
    assert ack["lease_expires_at"] == pytest.approx(time.time() + 60, abs=5)
    assert (state["type"], state["owner"]) == ("hijack_state", "me")
    assert [frame["type"] for frame in watcher.take()] == ["hijack_state"]
    # Also for a runtime that starts later.
    edge.wake()
    assert _until(edge) > time.monotonic() + 50


async def test_the_heartbeat_of_anybody_else_does_not() -> None:
    edge, _worker, _driver = await _driving()
    watcher = await edge.browser(subject="another")
    watcher.take()
    edge.runtime.hijack.session.lease_expires_at = time.monotonic() + 5
    await edge.say(watcher, {"type": "heartbeat"})
    assert _until(edge) < time.monotonic() + 6
    assert watcher.take() == []


async def test_a_heartbeat_after_the_lease_has_run_out_brings_nothing_back() -> None:
    edge, _worker, driver = await _driving()
    edge.runtime.hijack.session.lease_expires_at = time.monotonic() - 1
    await edge.say(driver, {"type": "heartbeat"})
    assert driver.take() == []
    assert edge.runtime.hijack.session is None


def _asked(worker: Socket) -> list[dict[str, Any]]:
    return [frame for frame in worker.take() if frame["type"] == "snapshot_req"]


async def test_the_screen_is_asked_of_the_worker() -> None:
    edge = Edge(registry=for_everybody())
    worker, watcher = await edge.worker(), await edge.browser("viewer")
    await edge.say(watcher, {"type": "snapshot_req"})
    (asked,) = _asked(worker)
    assert asked["req_id"]
    assert asked["ts"] == pytest.approx(time.time(), abs=5)


async def test_during_a_hijack_only_for_who_drives() -> None:
    """A screen in between would answer the prompt that he waits for."""
    edge, worker, driver = await _driving()
    watcher = await edge.browser(subject="another")
    await edge.say(watcher, {"type": "snapshot_req"})
    assert _asked(worker) == []
    await edge.say(driver, {"type": "snapshot_req"})
    assert len(_asked(worker)) == 1


async def test_a_frame_that_only_workers_send_is_passed_over() -> None:
    edge, worker, driver = await _driving()
    await edge.say(driver, {"type": "worker_connected"})
    assert (worker.take(), driver.take()) == ([], [])


async def test_without_a_worker_there_is_nobody_to_ask() -> None:
    edge = Edge()
    watcher = await edge.browser()
    watcher.take()
    await edge.say(watcher, {"type": "snapshot_req"})
    assert watcher.take() == []


async def test_a_hijack_that_is_resumed_outlives_the_connection_before() -> None:
    edge = Edge()
    worker, before = await edge.worker(), await edge.browser()
    token = before.take()[0]["resume_token"]
    await edge.say(before, {"type": "hijack_request"})
    after = await edge.browser()
    await edge.say(after, {"type": "resume", "token": token})
    before.take()
    await edge.say(before, {"type": "input", "data": "x"})
    assert before.take() == [{"type": "error", "message": "not_owner"}]
    before.closed = (1000, "")
    await edge.runtime.webSocketClose(before, 1000, "")
    worker.take()
    after.take()
    await edge.say(after, {"type": "input", "data": "ls"})
    assert after.take() == []
    assert [(frame["type"], frame["data"]) for frame in worker.take()] == [("data", "ls")]


async def test_a_heartbeat_over_rest_that_ends_the_lease_says_so_to_everybody() -> None:
    """The first who looks at a lease that has run out ends it, and everybody has to know that nobody drives."""
    edge = Edge(registry=for_everybody())
    worker, watcher = await edge.worker(), await edge.browser(subject="another")
    admin = signed_in("admin", "me")
    _, lease = await edge.ask("/worker/s1/hijack/acquire", method="POST", body={}, headers=admin)
    worker.take()
    watcher.take()
    edge.runtime.hijack.session.lease_expires_at = time.monotonic() - 1
    path = f"/worker/s1/hijack/{lease['hijack_id']}/heartbeat"
    status, _ = await edge.ask(path, method="POST", body={}, headers=admin)
    assert status == 409
    assert [frame["action"] for frame in worker.take()] == ["resume"]
    assert [(frame["type"], frame["hijacked"]) for frame in watcher.take()] == [("hijack_state", False)]
    # Whoever asks again ends nothing.
    assert (await edge.ask(path, method="POST", body={}, headers=admin))[0] == 409
    assert watcher.take() == []
