#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A browser's lease is held in the name of its resume token.

Whoever has the token takes the browser's place, its role and its hijack. So
the name of the holder leaves the object for nobody: not for the worker, that
runs what an admin types into it, not for the log, and not for a caller of the
REST API, who cannot make the lease his either.
"""

from __future__ import annotations

import logging
from typing import Any

import pytest
from cf_session_doubles import Edge, Socket, signed_in


async def _hijacked(edge: Edge) -> tuple[Socket, Socket, str]:
    """A session a browser has hijacked. @returns the worker, the browser and its resume token."""
    worker, browser = await edge.worker(), await edge.browser("admin")
    token = next(frame["resume_token"] for frame in browser.take() if frame["type"] == "hello")
    await _say(edge, browser, "hijack_request")
    assert edge.runtime.hijack.session is not None
    return worker, browser, token


async def _say(edge: Edge, browser: Socket, kind: str, **fields: Any) -> None:
    from provide.uterm.control_channel import encode_control_frame

    await edge.runtime.webSocketMessage(browser, encode_control_frame({"type": kind, **fields}))


def _controls(worker: Socket) -> list[tuple[str, str]]:
    return [(frame["action"], frame["owner"]) for frame in worker.take() if frame["type"] == "control"]


async def test_the_worker_is_not_told_who_holds_the_hijack() -> None:
    edge = Edge()
    worker, browser, _token = await _hijacked(edge)
    await _say(edge, browser, "hijack_step")
    await _say(edge, browser, "hijack_release")
    assert _controls(worker) == [("pause", "browser"), ("step", "browser"), ("resume", "browser")]


async def test_nor_when_it_comes_back_while_the_hijack_goes_on() -> None:
    edge = Edge()
    await _hijacked(edge)
    assert _controls(await edge.worker()) == [("pause", "browser")]


async def test_nor_when_a_browser_takes_its_hijack_up_again() -> None:
    edge = Edge()
    worker, browser, token = await _hijacked(edge)
    await edge.runtime.webSocketClose(browser, 1001, "")
    worker.take()

    await _say(edge, await edge.browser("admin"), "resume", token=token)
    assert _controls(worker) == [("pause", "browser")]


async def test_nor_by_a_step_over_the_api() -> None:
    edge = Edge()
    worker, _browser, _token = await _hijacked(edge)
    worker.take()
    session = edge.runtime.hijack.session
    assert session is not None
    path = f"/worker/s1/hijack/{session.hijack_id}/step"
    assert (await edge.ask(path, method="POST", body={}, headers=signed_in("admin")))[0] == 200
    assert _controls(worker) == [("step", "browser")]


async def test_the_name_a_caller_of_the_api_gave_himself_is_passed_on() -> None:
    edge = Edge()
    worker = await edge.worker()
    status, _ = await edge.ask(
        "/worker/s1/hijack/acquire", method="POST", body={"owner": "nightly"}, headers=signed_in("admin")
    )
    assert status == 200
    assert _controls(worker) == [("pause", "nightly")]


async def test_the_log_does_not_say_it_when_a_lease_runs_out(caplog: pytest.LogCaptureFixture) -> None:
    edge = Edge()
    _worker, _browser, token = await _hijacked(edge)
    assert edge.runtime.hijack.session is not None
    edge.runtime.hijack.session.lease_expires_at = 0.0
    with caplog.at_level(logging.DEBUG):
        await edge.runtime.alarm()
    assert "expired lease" in caplog.text
    assert token not in caplog.text


async def test_nobody_renews_a_lease_that_he_did_not_acquire() -> None:
    edge = Edge()
    _worker, _browser, token = await _hijacked(edge)
    for owner in (f"browser:{token}", "operator"):
        status, _ = await edge.ask(
            "/worker/s1/hijack/acquire", method="POST", body={"owner": owner}, headers=signed_in("admin", "mallory")
        )
        assert status == 409
    assert edge.runtime.hijack.session is not None
    assert edge.runtime.hijack.session.acquired_by is None
