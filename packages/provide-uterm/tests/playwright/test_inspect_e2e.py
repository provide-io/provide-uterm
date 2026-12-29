#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Playwright E2E tests for the HTTP inspect/intercept UI.

Verifies:
- Inspect view loads and shows connected status
- HTTP requests appear in the list when the worker sends frames
- Intercept toggle works (ON/OFF)
- PAUSED badge appears on intercepted requests
- Forward/Drop action buttons resolve paused requests

Dual-mode:
- default python → in-process TermHub + tunnel routes (fast)
- UTERM_MULTI_BACKEND / a language port → real language server /tunnel and hosted inspect page
"""

from __future__ import annotations

import asyncio
import json
import threading
import time
import uuid
from collections.abc import Iterator
from typing import Any

import pytest
import uvicorn
from fastapi import FastAPI
from playwright.sync_api import Page, Route, expect
from starlette.responses import HTMLResponse

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.protocol import CHANNEL_HTTP, encode_frame

from .backend_server import WORKER_BEARER, stop_uvicorn_thread
from .ui_routes import multi_backend_env

# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


def _inspect_page_html(session_id: str, assets_path: str) -> str:
    """Generate an inspect page using the server's UI helper."""
    from provide.uterm.server.ui import inspect_page_html

    return inspect_page_html(
        title=f"Inspect {session_id}",
        assets_path=assets_path,
        session_id=session_id,
        app_path="/app",
    )


@pytest.fixture(scope="session")
def inspect_server() -> Iterator[tuple[str, str]]:
    """Session-scoped inspect surface (dual-mode).

    * default python in-process TermHub + /tunnel + /app/inspect
    * multi-backend / a language port → subprocess server serving its own UI
    """
    import importlib.resources

    if multi_backend_env():
        from .backend_server import SUITE_CONFIG, spawn_backend_server

        # TunnelWorker supplies the demo session. A shell starting in parallel
        # can replace it after the browser connects.
        with spawn_backend_server(SUITE_CONFIG + "auto_start = false\n") as srv:
            yield srv.base_url, srv.jwt
        return

    hub = TermHub(resolve_browser_role=lambda _ws, _wid: "admin", allow_workers_without_token=True)
    app = FastAPI()
    app.include_router(
        hub.create_router(extra_route_registrars=[register_tunnel_routes]),
    )

    frontend = importlib.resources.files("provide.uterm.server") / "frontend"
    frontend_str = str(frontend)

    from starlette.staticfiles import StaticFiles

    @app.get("/app/inspect/{session_id}")
    async def inspect_page(session_id: str) -> HTMLResponse:
        return HTMLResponse(_inspect_page_html(session_id, "/_static"))

    app.mount("/_static", StaticFiles(directory=frontend_str, html=True), name="assets")

    uvi_config = uvicorn.Config(app, host="127.0.0.1", port=0, log_level="critical")
    server = uvicorn.Server(uvi_config)
    thread = threading.Thread(target=server.run, daemon=True)
    thread.start()

    deadline = time.monotonic() + 10
    while not server.started:
        if time.monotonic() > deadline:
            raise RuntimeError("inspect_server: did not start")
        time.sleep(0.05)

    port = server.servers[0].sockets[0].getsockname()[1]
    base_url = f"http://127.0.0.1:{port}"
    yield base_url, ""

    stop_uvicorn_thread(server, thread)


class TunnelWorker:
    """Background thread that connects as a tunnel worker and sends HTTP frames."""

    def __init__(self, base_url: str, worker_id: str) -> None:
        self._base_url = base_url
        self._worker_id = worker_id
        self._connected = threading.Event()
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._ws: Any = None
        self._loop: asyncio.AbstractEventLoop | None = None
        self._error: str | None = None

    def start(self) -> TunnelWorker:
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()
        if not self._connected.wait(timeout=15.0):
            raise RuntimeError(f"TunnelWorker: did not connect ({self._error or 'timeout'})")
        if self._ws is None:
            raise RuntimeError(f"TunnelWorker: connect failed ({self._error or 'unknown'})")
        return self

    def _run(self) -> None:
        self._loop = asyncio.new_event_loop()
        asyncio.set_event_loop(self._loop)
        try:
            self._loop.run_until_complete(self._connect())
        finally:
            self._loop.close()

    async def _connect(self) -> None:
        import websockets

        ws_url = self._base_url.replace("http://", "ws://") + f"/tunnel/{self._worker_id}"
        headers: dict[str, str] = {}
        if multi_backend_env():
            headers["Authorization"] = f"Bearer {WORKER_BEARER}"
        try:
            async with websockets.connect(
                ws_url,
                additional_headers=headers or None,
                open_timeout=10,
            ) as ws:
                self._ws = ws
                self._connected.set()
                while not self._stop.is_set():
                    try:
                        await asyncio.wait_for(ws.recv(), timeout=0.2)
                    except TimeoutError:
                        continue
                    except Exception:
                        break
        except Exception as exc:
            self._error = f"{type(exc).__name__}: {exc}"
            self._connected.set()

    def send_http_req(self, rid: str, method: str, url: str, *, intercepted: bool = False) -> None:
        """Send an http_req frame via the tunnel."""
        msg = {
            "type": "http_req",
            "id": rid,
            "ts": time.time(),
            "method": method,
            "url": url,
            "headers": {"content-type": "text/plain"},
            "body_size": 0,
            "intercepted": intercepted,
            "_channel": "http",
        }
        payload = json.dumps(msg).encode()
        frame = encode_frame(CHANNEL_HTTP, payload)
        if self._ws and self._loop:
            asyncio.run_coroutine_threadsafe(self._ws.send(frame), self._loop)

    def send_http_res(self, rid: str, status: int = 200) -> None:
        """Send an http_res frame via the tunnel."""
        msg = {
            "type": "http_res",
            "id": rid,
            "ts": time.time(),
            "status": status,
            "status_text": "OK",
            "headers": {},
            "body_size": 0,
            "duration_ms": 42,
            "_channel": "http",
        }
        payload = json.dumps(msg).encode()
        frame = encode_frame(CHANNEL_HTTP, payload)
        if self._ws and self._loop:
            asyncio.run_coroutine_threadsafe(self._ws.send(frame), self._loop)

    def stop(self) -> None:
        self._stop.set()
        if self._thread:
            self._thread.join(timeout=3)


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------


def _send_until_listed(
    worker: TunnelWorker,
    locator: Any,
    method: str,
    url: str,
    *,
    intercepted: bool = False,
    attempts: int = 8,
) -> str:
    """Send an http_req frame until the inspect UI shows it, and say which landed.

    The tunnel relay is live, not buffered. A frame the worker sends before the
    server has registered this browser as a subscriber is broadcast to nobody and
    dropped, and no `expect` timeout afterwards can recover it -- which is why
    the failure read as "0 requests" rather than as a slow row.

    Waiting for the UI to say "Connected" is not enough: that is the browser's
    own socket state, not proof the server finished wiring the relay. The gap is
    small enough that the fixed sleep this replaces hid it on the Python and Go
    servers, while csharp failed about one run in three.

    Each attempt uses a fresh id because inspectStore.addRequest appends without
    deduplicating, so resending one id would stack rows and trip Playwright's
    strict mode. Callers assert against `.first` for the same reason.

    Returns the id that landed. A caller sending the matching http_res has to
    use it rather than assuming the first attempt was the one that arrived,
    since a response carrying an id nothing registered updates no row.
    """
    for attempt in range(attempts):
        rid = f"r{attempt}"
        worker.send_http_req(rid, method, url, intercepted=intercepted)
        try:
            expect(locator).to_be_visible(timeout=1500)
            return rid
        except AssertionError:
            if attempt == attempts - 1:
                raise
    raise AssertionError("unreachable: the loop above returns or raises")


@pytest.fixture
def connected_inspector(page: Page, inspect_server: tuple[str, str]) -> Iterator[TunnelWorker]:
    """Use the hosted page for a configured session on the subprocess server."""
    base_url, jwt = inspect_server
    worker_id = "demo" if multi_backend_env() else f"e2e-{uuid.uuid4().hex}"
    url = f"{base_url}/app/inspect/{worker_id}"

    if jwt:
        # Only the document request to this test server needs the dev login.
        def sign_in(route: Route) -> None:
            route.continue_(headers={**route.request.headers, "Authorization": f"Bearer {jwt}"})

        page.route(url, sign_in, times=1)

    worker = TunnelWorker(base_url, worker_id).start()
    try:
        response = page.goto(url, wait_until="domcontentloaded")
        assert response is not None and response.ok
        expect(page.get_by_text("Connected", exact=True)).to_be_visible(timeout=15000)
        yield worker
    finally:
        worker.stop()


@pytest.mark.playwright
class TestInspectE2E:
    """E2E tests for the inspect/intercept browser UI."""

    def test_inspect_page_loads_and_connects(self, page: Page, connected_inspector: TunnelWorker) -> None:
        """The status remains connected once the document is ready."""
        expect(page.get_by_text("Connected", exact=True)).to_be_visible()

    def test_http_requests_appear_in_list(self, page: Page, connected_inspector: TunnelWorker) -> None:
        """HTTP requests sent by the worker appear in the inspect list."""

        rid = _send_until_listed(connected_inspector, page.get_by_text("/api/users").first, "GET", "/api/users")

        expect(page.locator("span", has_text="GET").first).to_be_visible(timeout=8000)

        # The response needs the id that actually landed, and no retry of its
        # own: the row above proves the relay is wired, so this frame cannot be
        # dropped the way the request could. expect() covers it being slow.
        connected_inspector.send_http_res(rid, 200)

        expect(page.get_by_text("200").first).to_be_visible(timeout=5000)

    def test_intercept_toggle_visible(self, page: Page, connected_inspector: TunnelWorker) -> None:
        """Inspect and Intercept toggle buttons are visible."""

        inspect_toggle = page.get_by_role("button", name="Inspect: ON")
        intercept_toggle = page.get_by_role("button", name="Intercept: OFF")

        expect(inspect_toggle).to_be_visible()
        expect(intercept_toggle).to_be_visible()

    def test_paused_badge_on_intercepted_request(self, page: Page, connected_inspector: TunnelWorker) -> None:
        """Intercepted requests show a PAUSED badge."""

        _send_until_listed(
            connected_inspector,
            page.get_by_text("PAUSED").first,
            "POST",
            "/api/data",
            intercepted=True,
        )

    def test_action_buttons_on_paused_request(self, page: Page, connected_inspector: TunnelWorker) -> None:
        """Clicking a paused request shows Forward/Drop/Modify buttons."""

        # Waiting for the row before clicking is what names the failure:
        # click() auto-waits too, but reports only "Locator.click: Timeout
        # 30000ms exceeded" when it gives up, which cannot distinguish a row
        # that never arrived from one that arrived and was not clickable.
        # _send_until_listed does that wait, and retries the send so a row that
        # never arrived is no longer one of the possibilities.
        request_row = page.get_by_text("/api/test").first
        _send_until_listed(connected_inspector, request_row, "GET", "/api/test", intercepted=True)

        # No settle after the click. Unlike the send above, this is a local DOM
        # action: the detail panel renders from state the browser already holds,
        # so the buttons can be late but never lost, and expect() waits for
        # exactly that. A fixed sleep here would only decide how long the test
        # takes when it passes.
        request_row.click()

        expect(page.get_by_role("button", name="Forward", exact=True)).to_be_visible(timeout=5000)
        expect(page.get_by_role("button", name="Drop")).to_be_visible()
        expect(page.get_by_role("button", name="Modify & Forward")).to_be_visible()
