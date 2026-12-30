#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Textual TUI app for ``uterm watch``."""

from __future__ import annotations

from base64 import b64decode
from dataclasses import dataclass, field
from typing import Any, ClassVar

from rich.text import Text
from textual import on, work, worker
from textual.app import App, ComposeResult
from textual.binding import Binding
from textual.containers import Vertical
from textual.coordinate import Coordinate
from textual.markup import escape
from textual.screen import ModalScreen
from textual.widgets import DataTable, Footer, Header, Static
from websockets.exceptions import InvalidStatus
from websockets.sync.client import connect

from provide.uterm.cli._tunnel_socket import why_ended, why_refused
from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, ControlFrameProtocolError
from provide.uterm.transports.ws_dial import DEFAULT_WS_MESSAGE_BYTES, NoRedirectSyncConnection, message_limit


@dataclass
class Exchange:
    """One HTTP request/response pair."""

    req_id: str
    method: str = ""
    url: str = ""
    req_headers: dict[str, str] = field(default_factory=dict)
    req_body_b64: str | None = None
    req_body_size: int = 0
    req_body_truncated: bool = False
    req_body_binary: bool = False
    status: int | None = None
    status_text: str = ""
    duration_ms: float | None = None
    res_headers: dict[str, str] = field(default_factory=dict)
    res_body_b64: str | None = None
    res_body_size: int = 0
    res_body_truncated: bool = False
    res_body_binary: bool = False


def human_size(n: int) -> str:
    if n < 1024:
        return f"{n}B"
    if n < 1024 * 1024:
        return f"{n / 1024:.1f}KB"
    return f"{n / (1024 * 1024):.1f}MB"


def status_style(status: int | None) -> str:
    if status is None:
        return "dim"
    if status >= 500:
        return "bold red"
    if status >= 400:
        return "bold yellow"
    if status >= 300:
        return "yellow"
    return "bold green"


def _status_color(status: int | None) -> str:
    """Use the same response colors on the terminal table and detail panel."""
    return {
        "bold green": "bold #86efc1",
        "yellow": "#ffca78",
        "bold yellow": "bold #ffca78",
        "bold red": "bold #ff9791",
        "dim": "#adc2ca",
    }[status_style(status)]


class HttpFrames:
    """What the messages to a viewer say about HTTP. One goes on where the last one ended."""

    def __init__(self) -> None:
        self._decoder = ControlFrameDecoder()

    def read(self, message: str) -> list[dict[str, Any]]:
        try:
            chunks = self._decoder.feed(message)
        except ControlFrameProtocolError:
            # Nothing of a message that makes no sense is taken. The next may.
            return []
        return [
            chunk.control
            for chunk in chunks
            if isinstance(chunk, ControlChunk) and chunk.control.get("_channel") == "http"
        ]


def _decode_body(b64: str | None, truncated: bool, binary: bool, size: int) -> str:
    if b64:
        try:
            return b64decode(b64).decode("utf-8", errors="replace")
        except Exception:
            return "(decode error)"
    if truncated:
        return f"(truncated, {human_size(size)})"
    if binary:
        return f"(binary, {human_size(size)})"
    return ""


class DetailScreen(ModalScreen[None]):
    """Modal overlay showing request/response detail."""

    BINDINGS: ClassVar[list[Binding | tuple[str, str] | tuple[str, str, str]]] = [Binding("escape", "dismiss", "Close")]

    def __init__(self, exchange: Exchange) -> None:
        super().__init__()
        self.exchange = exchange

    def compose(self) -> ComposeResult:
        ex = self.exchange
        lines = _detail_lines(ex)
        yield Static("\n".join(lines), id="detail-content")

    DEFAULT_CSS = """
    DetailScreen { align: center middle; }
    #detail-content {
        width: 80%;
        max-height: 80%;
        overflow-y: auto;
        background: #101e27;
        color: #eef6f4;
        padding: 1 2;
        border: round #86efc1;
    }
    """


def _duration(ex: Exchange) -> str:
    return f"{ex.duration_ms:.0f}ms" if ex.duration_ms is not None else "-"


def _detail_lines(ex: Exchange) -> list[str]:
    lines = [f"[bold]{escape(ex.method)} {escape(ex.url)}[/bold]"]
    if ex.status is not None:
        lines.append(f"[{_status_color(ex.status)}]{ex.status} {escape(ex.status_text)}[/] — {_duration(ex)}")
    lines.append("")
    lines.append("[bold]Request Headers[/bold]")
    for k, v in ex.req_headers.items():
        lines.append(f"  [#8acaff]{escape(k)}:[/] {escape(v)}")
    req_body = _decode_body(ex.req_body_b64, ex.req_body_truncated, ex.req_body_binary, ex.req_body_size)
    if req_body:
        lines.append("\n[bold]Request Body[/bold]")
        lines.append(escape(req_body))
    if ex.status is not None:
        lines.append("\n[bold]Response Headers[/bold]")
        for k, v in ex.res_headers.items():
            lines.append(f"  [#8acaff]{escape(k)}:[/] {escape(v)}")
        res_body = _decode_body(ex.res_body_b64, ex.res_body_truncated, ex.res_body_binary, ex.res_body_size)
        if res_body:
            lines.append("\n[bold]Response Body[/bold]")
            lines.append(escape(res_body))
    return lines


class WatchApp(App[None]):
    """Textual TUI for watching HTTP tunnel traffic."""

    TITLE = "uterm watch"
    SUB_TITLE = "HTTP traffic"
    _HINT = "Select a request and press [bold #86efc1]Enter[/] to see headers and body."
    BINDINGS: ClassVar[list[Binding | tuple[str, str] | tuple[str, str, str]]] = [
        Binding("q", "quit", "Quit"),
        Binding("l", "cycle_layout", "Layout"),
        Binding("f", "cycle_method", "Method"),
    ]

    # The requests above their details, beside them, or alone.
    CSS = """
    Screen, #request-table { background: #091219; color: #eef6f4; }
    Header, Footer { background: #101e27; color: #86efc1; }
    #request-table > .datatable--header { background: #182b36; color: #adc2ca; text-style: bold; }
    #request-table > .datatable--cursor { background: #86efc1; color: #082219; text-style: bold; }
    #exchanges { height: 1fr; }
    #exchanges.vertical { layout: horizontal; }
    #exchanges.modal #detail-pane { display: none; }
    #request-table { height: 1fr; width: 1fr; }
    #detail-pane {
        height: 1fr; width: 1fr; overflow-y: auto; padding: 1;
        background: #101e27; color: #eef6f4;
    }
    #status-bar { height: auto; background: #182b36; color: #adc2ca; padding: 0 1; }
    """

    def __init__(
        self,
        ws_url: str,
        tunnel_id: str,
        initial_layout: str = "horizontal",
        headers: dict[str, str] | None = None,
        max_message_bytes: int = DEFAULT_WS_MESSAGE_BYTES,
    ) -> None:
        super().__init__()
        self._max_message_bytes = message_limit(max_message_bytes)
        self._ws_url = ws_url
        self._tunnel_id = tunnel_id
        self._layout_mode = initial_layout
        self._headers = dict(headers or {})
        self._exchanges: list[Exchange] = []
        self._method_filter: str = ""
        self._connected = False
        self._ended_because = ""
        self._request_count = 0
        self._selected: Exchange | None = None

    def compose(self) -> ComposeResult:
        yield Header()
        with Vertical(id="exchanges", classes=self._layout_mode):
            yield DataTable(id="request-table", cursor_foreground_priority="css")
            yield Static(self._HINT, id="detail-pane")
        yield Static("", id="status-bar")
        yield Footer()

    def on_mount(self) -> None:
        table = self.query_one("#request-table", DataTable)
        table.add_columns("Method", "URL", "Status", "Duration", "Size")
        table.cursor_type = "row"
        self._update_status()
        self._connect_ws()

    @work(thread=True)
    def _connect_ws(self) -> None:
        current = worker.get_current_worker()
        ws = None
        try:
            with connect(
                self._ws_url,
                max_size=self._max_message_bytes,
                compression=None,
                additional_headers=self._headers or None,
                create_connection=NoRedirectSyncConnection,
            ) as ws:
                self._connected = True
                self.call_from_thread(self._update_status)
                frames = HttpFrames()
                while not current.is_cancelled:
                    try:
                        msg = ws.recv(timeout=1)
                    except TimeoutError:
                        continue
                    if isinstance(msg, str):
                        for frame in frames.read(msg):
                            self.call_from_thread(self._handle_frame, frame)
        except InvalidStatus as exc:
            self._ended_because = why_refused(exc)
        except Exception:
            self._ended_because = "" if ws is None else why_ended(ws)
        self._connected = False
        if not current.is_cancelled:
            self.call_from_thread(self._update_status)

    def _handle_frame(self, frame: dict[str, Any]) -> None:
        ftype = frame.get("type")
        if ftype == "http_req":
            ex = Exchange(
                req_id=str(frame.get("id", "")),
                method=str(frame.get("method", "")),
                url=str(frame.get("url", "")),
                req_headers=frame.get("headers") or {},
                req_body_b64=frame.get("body_b64"),
                req_body_size=int(frame.get("body_size", 0)),
                req_body_truncated=bool(frame.get("body_truncated")),
                req_body_binary=bool(frame.get("body_binary")),
            )
            self._exchanges.append(ex)
            self._request_count = len(self._exchanges)
            self._add_table_row(ex)
            self._update_status()
        elif ftype == "http_res":  # pragma: no branch — other ftypes ignored
            rid = str(frame.get("id", ""))
            for ex in reversed(self._exchanges):
                if ex.req_id == rid:
                    ex.status = int(frame.get("status", 0))
                    ex.status_text = str(frame.get("status_text", ""))
                    ex.duration_ms = float(frame.get("duration_ms", 0))
                    ex.res_headers = frame.get("headers") or {}
                    ex.res_body_b64 = frame.get("body_b64")
                    ex.res_body_size = int(frame.get("body_size", 0))
                    ex.res_body_truncated = bool(frame.get("body_truncated"))
                    ex.res_body_binary = bool(frame.get("body_binary"))
                    self._update_table_row(ex)
                    break

    def _add_table_row(self, ex: Exchange) -> None:
        if self._method_filter and ex.method != self._method_filter:
            return
        table = self.query_one("#request-table", DataTable)
        table.add_row(Text(ex.method), Text(ex.url), "...", "-", "-", key=ex.req_id)
        table.scroll_end()

    def _update_table_row(self, ex: Exchange) -> None:
        table = self.query_one("#request-table", DataTable)
        for i, rk in enumerate(table.rows):  # pragma: no branch — no-match is no-op residual
            if rk.value == ex.req_id:
                table.update_cell_at(Coordinate(i, 2), Text(str(ex.status), style=_status_color(ex.status)))
                table.update_cell_at(Coordinate(i, 3), _duration(ex))
                table.update_cell_at(Coordinate(i, 4), human_size(ex.res_body_size))
                if self._selected is ex:
                    self.query_one("#detail-pane", Static).update("\n".join(_detail_lines(ex)))
                break

    def _update_status(self) -> None:
        try:
            bar = self.query_one("#status-bar", Static)
        except Exception:
            return  # Widget not mounted yet (e.g., during startup/teardown)
        why = f": {escape(self._ended_because)}" if self._ended_because else ""
        conn = "Connected" if self._connected else f"Disconnected{why}"
        color = "#86efc1" if self._connected else "#ffca78"
        count = self.query_one("#request-table", DataTable).row_count
        if self._selected is None:
            hint = self._HINT
            if not count:
                if self._method_filter and self._request_count:
                    hint = "No matching requests. Press [bold]f[/] to change the method filter."
                elif self._connected:
                    hint = "Waiting for traffic. Send a request through this tunnel to see it here."
                else:
                    hint = "No connection yet. Check the tunnel and your sign-in, then run uterm watch again."
            self.query_one("#detail-pane", Static).update(hint)
        visible = f"{count}/{self._request_count}" if self._method_filter else str(count)
        noun = "request" if self._request_count == 1 else "requests"
        bar.update(
            f"[bold]{escape(self._tunnel_id)}[/]  [{color}]{conn}[/]  {visible} {noun}"
            f"  ·  {self._method_filter or 'All methods'}  ·  {self._layout_mode.title()}"
        )

    @on(DataTable.RowSelected)
    def _on_row_selected(self, event: DataTable.RowSelected) -> None:
        rid = str(event.row_key.value)
        ex = next((e for e in self._exchanges if e.req_id == rid), None)
        if ex is None:
            return
        if self._layout_mode == "modal":
            self.push_screen(DetailScreen(ex))
        else:
            self._selected = ex
            pane = self.query_one("#detail-pane", Static)
            pane.update("\n".join(_detail_lines(ex)))

    _METHODS: ClassVar[list[str]] = ["", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"]

    def action_cycle_layout(self) -> None:
        modes = ["horizontal", "vertical", "modal"]
        idx = modes.index(self._layout_mode)
        self._layout_mode = modes[(idx + 1) % len(modes)]
        self.query_one("#exchanges").set_classes(self._layout_mode)
        self._update_status()

    def action_cycle_method(self) -> None:
        idx = self._METHODS.index(self._method_filter) if self._method_filter in self._METHODS else 0
        self._method_filter = self._METHODS[(idx + 1) % len(self._METHODS)]
        self._selected = None
        self._rebuild_table()
        self._update_status()

    def _rebuild_table(self) -> None:
        table = self.query_one("#request-table", DataTable)
        table.clear()
        for ex in self._exchanges:
            if self._method_filter and ex.method != self._method_filter:
                continue
            status = Text(str(ex.status or "..."), style=_status_color(ex.status))
            dur = _duration(ex)
            size = human_size(ex.res_body_size) if ex.status else "-"
            table.add_row(Text(ex.method), Text(ex.url), status, dur, size, key=ex.req_id)
