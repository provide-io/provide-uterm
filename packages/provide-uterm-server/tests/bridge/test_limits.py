#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for WebSocket message size limits and rate limiting."""

from __future__ import annotations

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.uterm.client import connect_test_ws
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.ratelimit import TokenBucket

# ---------------------------------------------------------------------------
# TokenBucket unit tests
# ---------------------------------------------------------------------------


class TestTokenBucket:
    def test_allows_burst(self) -> None:
        bucket = TokenBucket(10, burst=3)
        assert bucket.allow()
        assert bucket.allow()
        assert bucket.allow()
        # Burst exhausted
        assert not bucket.allow()

    def test_defaults_burst_to_rate(self) -> None:
        bucket = TokenBucket(5)
        for _ in range(5):
            assert bucket.allow()
        assert not bucket.allow()

    def test_refills_over_time(self) -> None:
        import time

        bucket = TokenBucket(100, burst=1)
        assert bucket.allow()
        assert not bucket.allow()
        time.sleep(0.02)
        assert bucket.allow()


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _make_app(**hub_kwargs) -> tuple[FastAPI, TermHub]:
    if "resolve_browser_role" not in hub_kwargs:
        hub_kwargs["resolve_browser_role"] = lambda _ws, _worker_id: "operator"
    hub = TermHub(**hub_kwargs, allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(hub.create_router())
    return app, hub


def _read_worker_snapshot_req(worker) -> dict:
    msg = worker.receive_json()
    assert msg["type"] == "snapshot_req"
    return msg


def _read_initial_browser(browser) -> tuple[dict, dict]:
    hello = browser.receive_json()
    assert hello["type"] == "hello"
    hijack_state = browser.receive_json()
    assert hijack_state["type"] == "hijack_state"
    return hello, hijack_state


# ---------------------------------------------------------------------------
# Browser: oversized message → silently dropped
# ---------------------------------------------------------------------------


class TestBrowserOversizedMessage:
    def test_oversized_browser_message_dropped(self) -> None:
        import json as _json

        # min clamp is 1024, so use 1024 and send > 1024 bytes
        app, hub = _make_app(max_ws_message_bytes=1024)

        with TestClient(app) as client, connect_test_ws(client, "/ws/worker/w1/term") as worker:
            _read_worker_snapshot_req(worker)
            # Set open mode so browser can send input
            resp = client.post("/worker/w1/input_mode", json={"input_mode": "open"})
            assert resp.status_code == 200

            with connect_test_ws(client, "/ws/browser/w1/term") as browser:
                _read_initial_browser(browser)

                # Send oversized message (> 1024 bytes, dropped by handler)
                big = _json.dumps({"type": "input", "data": "x" * 2000})
                browser.send_text(big)

                # Follow up with a normal-sized input that goes through
                browser.send_json({"type": "input", "data": "ok"})

                # Worker should only see the "ok" input, not the oversized one
                for _ in range(10):
                    msg = worker.receive_json()
                    if msg.get("type") == "input":
                        assert msg["data"] == "ok"
                        break
                else:
                    raise AssertionError("input message not received by worker")


# ---------------------------------------------------------------------------
# Browser: rate limit exceeded → dropped
# ---------------------------------------------------------------------------


class TestBrowserRateLimit:
    def test_rate_limited_browser_messages_dropped(self) -> None:
        app, hub = _make_app(browser_rate_limit_per_sec=2)

        with TestClient(app) as client, connect_test_ws(client, "/ws/worker/w1/term") as worker:
            _read_worker_snapshot_req(worker)
            # Set open mode
            resp = client.post("/worker/w1/input_mode", json={"input_mode": "open"})
            assert resp.status_code == 200

            with connect_test_ws(client, "/ws/browser/w1/term") as browser:
                _read_initial_browser(browser)

                # Exhaust the bucket (burst=2) with real input
                browser.send_json({"type": "input", "data": "1"})
                browser.send_json({"type": "input", "data": "2"})
                # Third should be rate-limited (silently dropped)
                browser.send_json({"type": "input", "data": "dropped"})

                import time

                time.sleep(0.6)  # let bucket refill
                browser.send_json({"type": "input", "data": "after"})

                # Collect inputs received by worker
                inputs = []
                for _ in range(15):
                    msg = worker.receive_json()
                    if msg.get("type") == "input":
                        inputs.append(msg["data"])
                        if msg["data"] == "after":
                            break
                # "1" and "2" should arrive, "dropped" should not
                assert "1" in inputs
                assert "2" in inputs
                assert "dropped" not in inputs
                assert "after" in inputs


# ---------------------------------------------------------------------------
# Browser: input too long → error
# ---------------------------------------------------------------------------


class TestBrowserInputTooLong:
    def test_input_too_long_returns_error(self) -> None:
        app, hub = _make_app(max_input_chars=200)
        assert hub.max_input_chars == 200

        with TestClient(app) as client, connect_test_ws(client, "/ws/worker/w1/term") as worker:
            _read_worker_snapshot_req(worker)
            # Set open mode so browser can send input
            resp = client.post("/worker/w1/input_mode", json={"input_mode": "open"})
            assert resp.status_code == 200

            with connect_test_ws(client, "/ws/browser/w1/term") as browser:
                _read_initial_browser(browser)

                browser.send_json({"type": "input", "data": "a" * 201})
                error = browser.receive_json()
                assert error["type"] == "error"
                assert "too long" in error["message"].lower()


# ---------------------------------------------------------------------------
# Worker: oversized message → silently dropped
# ---------------------------------------------------------------------------


class TestWorkerOversizedMessage:
    def test_oversized_worker_message_dropped(self) -> None:
        # min clamp is 1024
        app, hub = _make_app(max_ws_message_bytes=1024)

        with TestClient(app) as client, connect_test_ws(client, "/ws/worker/w1/term") as worker:
            _read_worker_snapshot_req(worker)

            with connect_test_ws(client, "/ws/browser/w1/term") as browser:
                _read_initial_browser(browser)

                # Send normal-sized term data (should go through)
                worker.send_json({"type": "term", "data": "hi"})
                msg = browser.receive_json()
                assert msg["type"] == "term"
                assert msg["data"] == "hi"

                # Send oversized data > 1024 bytes (should be dropped)
                worker.send_json({"type": "term", "data": "x" * 2000})
                # Follow up with a small message to verify dropped
                worker.send_json({"type": "term", "data": "ok"})
                msg2 = browser.receive_json()
                assert msg2["type"] == "term"
                assert msg2["data"] == "ok"


# ---------------------------------------------------------------------------
# Worker: bursts continue to flow (no worker rate limit)
# ---------------------------------------------------------------------------


class TestWorkerBursts:
    def test_worker_term_burst_not_dropped(self) -> None:
        app, hub = _make_app()

        with TestClient(app) as client, connect_test_ws(client, "/ws/worker/w1/term") as worker:
            _read_worker_snapshot_req(worker)

            with connect_test_ws(client, "/ws/browser/w1/term") as browser:
                _read_initial_browser(browser)

                worker.send_json({"type": "term", "data": "1"})
                worker.send_json({"type": "term", "data": "2"})
                worker.send_json({"type": "term", "data": "3"})

                msgs = [browser.receive_json(), browser.receive_json(), browser.receive_json()]
                assert [msg["data"] for msg in msgs] == ["1", "2", "3"]


# ---------------------------------------------------------------------------
# Custom limits via constructor
# ---------------------------------------------------------------------------


class TestCustomLimits:
    def test_custom_limits_applied(self) -> None:
        hub = TermHub(
            max_ws_message_bytes=2048,
            max_input_chars=500,
            browser_rate_limit_per_sec=10,
            resolve_browser_role=lambda _ws, _worker_id: "operator",
            allow_workers_without_token=True,
        )
        assert hub.max_ws_message_bytes == 2048
        assert hub.max_input_chars == 500
        assert hub.browser_rate_limit_per_sec == 10.0

    def test_min_ws_message_bytes_clamped(self) -> None:
        hub = TermHub(max_ws_message_bytes=10, allow_workers_without_token=True)
        assert hub.max_ws_message_bytes == 1024  # minimum is 1024

    def test_min_input_chars_clamped(self) -> None:
        hub = TermHub(max_input_chars=10, allow_workers_without_token=True)
        assert hub.max_input_chars == 100  # minimum is 100

    def test_browser_control_rate_limit_default(self) -> None:
        hub = TermHub(resolve_browser_role=lambda _ws, _worker_id: "operator", allow_workers_without_token=True)
        assert hub.browser_control_rate_limit_per_sec == 10.0

    def test_browser_control_rate_limit_custom(self) -> None:
        hub = TermHub(
            browser_control_rate_limit_per_sec=4.5,
            resolve_browser_role=lambda _ws, _worker_id: "operator",
            allow_workers_without_token=True,
        )
        assert hub.browser_control_rate_limit_per_sec == 4.5

    def test_browser_control_rate_limit_clamped(self) -> None:
        """Negative/zero rates would mean 'never refill'; clamp to a positive floor."""
        hub = TermHub(
            browser_control_rate_limit_per_sec=0.0,
            resolve_browser_role=lambda _ws, _worker_id: "operator",
            allow_workers_without_token=True,
        )
        assert hub.browser_control_rate_limit_per_sec == pytest.approx(0.1)


class TestBrowserControlRateLimit:
    """Non-input control frames have their own (lower) budget so a hostile
    browser can't flood the hub with hijack_requests / presence_update
    bursts even when the input bucket is sized large for legitimate typing.
    """

    def test_control_frame_flood_logs_rate_limited(self, caplog: pytest.LogCaptureFixture) -> None:
        # Tight control budget; input budget left generous so this test
        # exercises only the control path.
        app, hub = _make_app(
            browser_rate_limit_per_sec=200,
            browser_control_rate_limit_per_sec=2,
        )

        caplog.set_level("WARNING", logger="provide.uterm.server.bridge.routes.websockets")
        with TestClient(app) as client, connect_test_ws(client, "/ws/worker/w1/term") as worker:
            _read_worker_snapshot_req(worker)
            resp = client.post("/worker/w1/input_mode", json={"input_mode": "open"})
            assert resp.status_code == 200

            with connect_test_ws(client, "/ws/browser/w1/term") as browser:
                _read_initial_browser(browser)
                # Burst through the bucket — at the rate of 2/sec with burst=2,
                # the 3rd-5th should trip the rate limit and emit the warning.
                for i in range(5):
                    browser.send_json({"type": "presence_update", "seq": i})
                # Send a quick input to flush the worker's read loop and give
                # the server time to process the burst.
                browser.send_json({"type": "input", "data": "x"})
                for _ in range(10):
                    msg = worker.receive_json()
                    if msg.get("type") == "input" and msg.get("data") == "x":
                        break

        rate_limit_msgs = [r for r in caplog.records if "ws_browser_control_rate_limited" in r.getMessage()]
        assert rate_limit_msgs, "expected at least one ws_browser_control_rate_limited warning"

    def test_control_budget_independent_of_input_budget(self) -> None:
        """A starved input bucket must not also starve control frames, and
        vice versa. Verify by configuration."""
        hub = TermHub(
            browser_rate_limit_per_sec=1,
            browser_control_rate_limit_per_sec=50,
            resolve_browser_role=lambda _ws, _worker_id: "operator",
            allow_workers_without_token=True,
        )
        assert hub.browser_rate_limit_per_sec == 1.0
        assert hub.browser_control_rate_limit_per_sec == 50.0
