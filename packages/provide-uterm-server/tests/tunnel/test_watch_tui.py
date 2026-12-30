#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Textual TUI tests for uterm watch using App.run_test()."""

from __future__ import annotations

import threading
from inspect import unwrap
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

import pytest
from textual.widgets import Static
from websockets.datastructures import Headers
from websockets.sync.server import Request, Response, ServerConnection, serve

from provide.uterm.cli._watch_app import Exchange, WatchApp, _detail_lines
from provide.uterm.control_channel import encode_control_frame


@pytest.fixture
def app(monkeypatch: pytest.MonkeyPatch) -> WatchApp:
    """Render without starting a network worker. Socket tests use their own servers."""
    watch = WatchApp(ws_url="", tunnel_id="test-tui", initial_layout="horizontal")
    monkeypatch.setattr(watch, "_connect_ws", lambda: None)
    return watch


class TestWatchAppRenders:
    async def test_guidance_tracks_visible_requests(self, app: WatchApp) -> None:
        async with app.run_test(size=(120, 40)):
            pane = app.query_one("#detail-pane", Static)
            assert "Check the tunnel" in str(pane.render())
            app._connected = True
            app._update_status()
            assert "Waiting for traffic" in str(pane.render())
            app._handle_frame({"type": "http_req", "id": "1", "method": "POST", "url": "/"})
            assert "Select a request" in str(pane.render())
            app.action_cycle_method()
            assert "No matching requests" in str(pane.render())
            app.action_cycle_method()
            assert "Select a request" in str(pane.render())

    async def test_replies_match_pending_requests_by_id(self, app: WatchApp) -> None:
        with patch.object(WatchApp, "_connect_ws") as dial:
            async with app.run_test(size=(120, 40)):
                for rid in ("first", "second"):
                    app._handle_frame({"type": "http_req", "id": rid, "method": "GET", "url": "/"})
                app._handle_frame({"type": "http_res", "id": "unseen", "status": 404})
                assert [exchange.status for exchange in app._exchanges] == [None, None]
                app._handle_frame({"type": "http_res", "id": "first", "status": 200})
                assert [exchange.status for exchange in app._exchanges] == [200, None]
        dial.assert_not_called()

    @pytest.mark.asyncio
    async def test_app_mounts_widgets(self, app: WatchApp) -> None:
        """App renders DataTable, detail pane, status bar, header, footer."""
        async with app.run_test(size=(120, 40)) as _pilot:
            assert app.query_one("#request-table") is not None
            assert app.query_one("#detail-pane") is not None
            assert app.query_one("#status-bar") is not None

    @pytest.mark.asyncio
    async def test_table_has_columns(self, app: WatchApp) -> None:
        """DataTable has the expected columns."""
        from textual.widgets import DataTable

        async with app.run_test(size=(120, 40)) as _pilot:
            table = app.query_one("#request-table", DataTable)
            col_labels = [str(c.label) for c in table.columns.values()]
            assert "Method" in col_labels
            assert "URL" in col_labels
            assert "Status" in col_labels
            assert "Duration" in col_labels
            assert "Size" in col_labels

    @pytest.mark.asyncio
    async def test_handle_http_req_adds_row(self, app: WatchApp) -> None:
        """_handle_frame with http_req adds a row to the table."""
        from textual.widgets import DataTable

        async with app.run_test(size=(120, 40)) as _pilot:
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "GET",
                    "url": "/api/test",
                    "headers": {"accept": "application/json"},
                    "body_size": 0,
                }
            )
            table = app.query_one("#request-table", DataTable)
            assert table.row_count == 1

    @pytest.mark.asyncio
    async def test_handle_http_res_updates_row(self, app: WatchApp) -> None:
        """_handle_frame with http_res updates the matching row."""
        async with app.run_test(size=(120, 40)) as _pilot:
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "POST",
                    "url": "/api/login",
                    "headers": {},
                    "body_size": 10,
                }
            )
            app._handle_frame(
                {
                    "type": "http_res",
                    "id": "r1",
                    "status": 200,
                    "status_text": "OK",
                    "headers": {},
                    "body_size": 24,
                    "duration_ms": 89,
                }
            )
            assert app._exchanges[0].status == 200
            assert app._exchanges[0].duration_ms == 89

    @pytest.mark.asyncio
    async def test_multiple_exchanges(self, app: WatchApp) -> None:
        """Multiple request/response pairs tracked correctly."""
        from textual.widgets import DataTable

        async with app.run_test(size=(120, 40)) as _pilot:
            for i in range(5):
                app._handle_frame(
                    {
                        "type": "http_req",
                        "id": f"r{i}",
                        "method": "GET",
                        "url": f"/api/item/{i}",
                        "headers": {},
                        "body_size": 0,
                    }
                )
                app._handle_frame(
                    {
                        "type": "http_res",
                        "id": f"r{i}",
                        "status": 200,
                        "status_text": "OK",
                        "headers": {},
                        "body_size": 10,
                        "duration_ms": i + 1.0,
                    }
                )
            table = app.query_one("#request-table", DataTable)
            assert table.row_count == 5
            assert len(app._exchanges) == 5


class TestWatchAppActions:
    @pytest.mark.asyncio
    async def test_cycle_layout(self, app: WatchApp) -> None:
        """Tab cycles through layout modes."""
        async with app.run_test(size=(120, 40)) as pilot:
            assert app._layout_mode == "horizontal"
            await pilot.press("l")
            assert app._layout_mode == "vertical"
            await pilot.press("l")
            assert app._layout_mode == "modal"
            await pilot.press("l")
            assert app._layout_mode == "horizontal"

    @pytest.mark.asyncio
    async def test_cycle_method_filter(self, app: WatchApp) -> None:
        """f cycles through method filters."""
        async with app.run_test(size=(120, 40)) as pilot:
            assert app._method_filter == ""
            await pilot.press("f")
            assert app._method_filter == "GET"
            await pilot.press("f")
            assert app._method_filter == "POST"

    @pytest.mark.asyncio
    async def test_method_filter_hides_rows(self, app: WatchApp) -> None:
        """Method filter hides non-matching rows on rebuild."""
        from textual.widgets import DataTable

        async with app.run_test(size=(120, 40)) as _pilot:
            app._handle_frame(
                {"type": "http_req", "id": "r1", "method": "GET", "url": "/a", "headers": {}, "body_size": 0}
            )
            app._handle_frame(
                {"type": "http_req", "id": "r2", "method": "POST", "url": "/b", "headers": {}, "body_size": 0}
            )
            table = app.query_one("#request-table", DataTable)
            assert table.row_count == 2

            app._method_filter = "GET"
            app._rebuild_table()
            assert table.row_count == 1

    @pytest.mark.asyncio
    async def test_quit(self, app: WatchApp) -> None:
        """q quits the app."""
        async with app.run_test(size=(120, 40)) as pilot:
            await pilot.press("q")


class TestDetailScreen:
    @pytest.mark.asyncio
    async def test_modal_detail_opens(self, app: WatchApp) -> None:
        """In modal layout, selecting a row pushes DetailScreen."""
        app._layout_mode = "modal"
        async with app.run_test(size=(120, 40)) as pilot:
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "GET",
                    "url": "/test",
                    "headers": {"accept": "text/html"},
                    "body_size": 0,
                }
            )
            app._handle_frame(
                {
                    "type": "http_res",
                    "id": "r1",
                    "status": 200,
                    "status_text": "OK",
                    "headers": {"content-type": "text/html"},
                    "body_size": 100,
                    "duration_ms": 42,
                }
            )
            # Select the row
            from textual.widgets import DataTable

            table = app.query_one("#request-table", DataTable)
            table.move_cursor(row=0)
            await pilot.press("enter")

    @pytest.mark.asyncio
    async def test_split_detail_updates_pane(self, app: WatchApp) -> None:
        """In horizontal layout, selecting a row updates the detail pane."""
        async with app.run_test(size=(120, 40)) as pilot:
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "POST",
                    "url": "/api",
                    "headers": {"content-type": "application/json"},
                    "body_size": 10,
                    "body_b64": "eyJ0ZXN0IjoxfQ==",
                }
            )
            app._handle_frame(
                {
                    "type": "http_res",
                    "id": "r1",
                    "status": 201,
                    "status_text": "Created",
                    "headers": {"x-id": "r1"},
                    "body_size": 5,
                    "duration_ms": 15,
                    "body_b64": "eyJvayI6MX0=",
                }
            )
            from textual.widgets import DataTable

            table = app.query_one("#request-table", DataTable)
            table.move_cursor(row=0)
            await pilot.press("enter")
            pane = app.query_one("#detail-pane", Static)
            # Static stores its content in _content or render() output
            content = str(pane.render())
            assert "POST" in content or "api" in content

    @pytest.mark.asyncio
    async def test_table_row_update_shows_status(self, app: WatchApp) -> None:
        """Response updates the table row with status, duration, size."""

        async with app.run_test(size=(120, 40)) as _pilot:
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "GET",
                    "url": "/x",
                    "headers": {},
                    "body_size": 0,
                }
            )
            app._handle_frame(
                {
                    "type": "http_res",
                    "id": "r1",
                    "status": 404,
                    "status_text": "Not Found",
                    "headers": {},
                    "body_size": 0,
                    "duration_ms": 3,
                }
            )
            assert app._exchanges[0].status == 404


class TestTableUpdateCoverage:
    @pytest.mark.asyncio
    async def test_method_filter_skips_add(self, app: WatchApp) -> None:
        """Line 250: _add_table_row returns early when filter doesn't match."""
        from textual.widgets import DataTable

        async with app.run_test(size=(120, 40)) as _pilot:
            app._method_filter = "POST"
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "GET",
                    "url": "/skip",
                    "headers": {},
                    "body_size": 0,
                }
            )
            table = app.query_one("#request-table", DataTable)
            assert table.row_count == 0  # Filtered out

    @pytest.mark.asyncio
    async def test_update_table_row_with_response(self, app: WatchApp) -> None:
        """Lines 259-262: _update_table_row calls update_cell_at."""
        from textual.widgets import DataTable

        async with app.run_test(size=(120, 40)) as _pilot:
            app._handle_frame(
                {
                    "type": "http_req",
                    "id": "r1",
                    "method": "GET",
                    "url": "/test",
                    "headers": {},
                    "body_size": 0,
                }
            )
            app._handle_frame(
                {
                    "type": "http_res",
                    "id": "r1",
                    "status": 200,
                    "status_text": "OK",
                    "headers": {},
                    "body_size": 100,
                    "duration_ms": 42,
                }
            )
            app.query_one("#request-table", DataTable)
            assert app._exchanges[0].status == 200

    @pytest.mark.asyncio
    async def test_update_status_without_widget(self, app: WatchApp) -> None:
        """Updating status before mount is harmless."""
        app._update_status()

    @pytest.mark.asyncio
    async def test_on_row_selected_unknown_id(self, app: WatchApp) -> None:
        """Line 277: _on_row_selected returns early for unknown row key."""
        async with app.run_test(size=(120, 40)) as _pilot:
            from textual.widgets import DataTable
            from textual.widgets._data_table import RowKey

            table = app.query_one("#request-table", DataTable)
            # Simulate event with unknown key
            event = DataTable.RowSelected(table, table.cursor_coordinate, RowKey("nonexistent"))
            app._on_row_selected(event)  # Should not raise


class TestDetailLines:
    def test_request_only(self) -> None:
        ex = Exchange(req_id="r1", method="GET", url="/api/test", req_headers={"accept": "text/html"})
        lines = _detail_lines(ex)
        assert any("GET /api/test" in line for line in lines)
        assert any("accept" in line for line in lines)

    def test_with_response(self) -> None:
        ex = Exchange(
            req_id="r1",
            method="POST",
            url="/api/login",
            req_headers={"content-type": "application/json"},
            status=200,
            status_text="OK",
            duration_ms=89,
            res_headers={"x-request-id": "r1"},
        )
        lines = _detail_lines(ex)
        assert any("200" in line for line in lines)
        assert any("x-request-id" in line for line in lines)


def test_watch_releases_the_socket_after_receive_fails(app: WatchApp) -> None:
    frame = {"type": "http_req", "id": "r1", "_channel": "http"}
    wire = encode_control_frame(frame)
    connection = MagicMock()
    connection.__enter__.return_value = connection
    connection.recv.side_effect = [b"ignored", wire[:6], TimeoutError(), wire[6:], OSError("closed")]
    connection.close_reason = "finished"
    with (
        patch("textual.worker.get_current_worker", return_value=SimpleNamespace(is_cancelled=False)),
        patch("provide.uterm.cli._watch_app.connect", return_value=connection),
        patch.object(app, "call_from_thread") as notify,
    ):
        unwrap(WatchApp._connect_ws)(app)

    connection.__enter__.assert_called_once_with()
    assert connection.recv.call_count == 5
    notify.assert_any_call(app._handle_frame, frame)
    connection.__exit__.assert_called_once()
    assert not app._connected
    assert app._ended_because == "finished"


def test_watch_reports_connection_failure_without_a_close_reason(app: WatchApp) -> None:
    with (
        patch("textual.worker.get_current_worker", return_value=SimpleNamespace(is_cancelled=False)),
        patch("provide.uterm.cli._watch_app.connect", side_effect=OSError("unavailable")),
        patch.object(app, "call_from_thread") as notify,
    ):
        unwrap(WatchApp._connect_ws)(app)

    notify.assert_called_once_with(app._update_status)
    assert not app._connected
    assert app._ended_because == ""


def test_watch_stops_reading_an_idle_socket_on_cancel(app: WatchApp) -> None:
    worker = SimpleNamespace(is_cancelled=False)
    connection = MagicMock()
    connection.__enter__.return_value = connection
    connection.close_reason = ""

    def cancel_on_timeout(*, timeout: float) -> None:
        if worker.is_cancelled:
            raise OSError("read after cancellation")
        worker.is_cancelled = True
        raise TimeoutError

    connection.recv.side_effect = cancel_on_timeout
    with (
        patch("textual.worker.get_current_worker", return_value=worker),
        patch("provide.uterm.cli._watch_app.connect", return_value=connection),
        patch.object(app, "call_from_thread") as notify,
    ):
        unwrap(WatchApp._connect_ws)(app)

    connection.recv.assert_called_once_with(timeout=1)
    connection.__exit__.assert_called_once_with(None, None, None)
    assert not app._connected
    notify.assert_called_once_with(app._update_status)


async def _status_bar(app: WatchApp, until: str) -> str:
    async with app.run_test(size=(200, 24)) as pilot:
        shown = ""
        for _ in range(200):
            await pilot.pause(0.02)
            shown = str(app.query_one("#status-bar", Static).render())
            if until in shown:
                break
        return shown


async def test_it_says_why_the_server_does_not_open_it() -> None:
    """In the answer to the handshake; there is no connection that it could close."""
    said = b'{"detail": "insufficient\\u001b [b]privileges"}'

    def refuse(_connection: ServerConnection, _request: Request) -> Response:
        return Response(403, "Forbidden", Headers({"Content-Length": str(len(said))}), said)

    with serve(lambda _connection: None, "127.0.0.1", 0, process_request=refuse) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        app = WatchApp(f"ws://127.0.0.1:{server.socket.getsockname()[1]}/ws/browser/t/term", "t")
        shown = await _status_bar(app, "privileges")
        server.shutdown()
    assert "t  Disconnected: insufficient [b]privileges  0 requests" in shown


async def test_it_says_why_the_server_has_ended_it() -> None:
    """Such as the sign-in, which this program cannot renew."""
    with serve(lambda connection: connection.close(4401, "your sign-in\x1b has [b]ended"), "127.0.0.1", 0) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        app = WatchApp(f"ws://127.0.0.1:{server.socket.getsockname()[1]}/ws/browser/t/term", "t")
        shown = await _status_bar(app, "sign-in")
        server.shutdown()
    assert "t  Disconnected: your sign-in has [b]ended  0 requests" in shown
