#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
import asyncio
import json
import struct
import sys
import tempfile
from pathlib import Path
from unittest.mock import AsyncMock, MagicMock, patch

import pytest

from provide.uterm import strip_ansi
from provide.uterm.pty.capture import (
    CHANNEL_CONNECT,
    CHANNEL_GEOMETRY,
    CHANNEL_INPUT,
    CHANNEL_STATS,
    CHANNEL_STDIN,
    CHANNEL_STDOUT,
    GEOMETRY,
    CaptureFrame,
    parse_geometry,
    parse_input_path,
)
from provide.uterm.pty.capture_connector import (
    CaptureConnector,
    _expected_stdin_socket_path,
    _is_descendant_of,
    _login_pid_from_session_id,
    _make_emulator,
)


def _make_frame(channel: int, data: bytes) -> bytes:
    return struct.pack(">BI", channel, len(data)) + data


async def _send_frames(path: str, frames: list[bytes]) -> None:
    _reader, writer = await asyncio.open_unix_connection(path)
    for frame in frames:
        writer.write(frame)
    await writer.drain()
    writer.close()
    await writer.wait_closed()


def _make_connector(td: str, **kwargs: object) -> CaptureConnector:
    path = str(Path(td) / "cap.sock")
    return CaptureConnector("test-cap-1", "Test Capture", {"socket_path": path, **kwargs})


def _mock_writer(*, drain_error: bool = False, wait_closed_error: bool = False) -> MagicMock:
    """A stand-in asyncio.StreamWriter: sync write/close, awaitable drain/wait_closed."""
    writer = MagicMock()
    writer.write = MagicMock()
    writer.drain = AsyncMock(side_effect=OSError("drain") if drain_error else None)
    writer.close = MagicMock()
    writer.wait_closed = AsyncMock(side_effect=OSError("wait_closed") if wait_closed_error else None)
    return writer


def test_unknown_config_key_rejected() -> None:
    with pytest.raises(ValueError, match="unknown config keys"):
        CaptureConnector("s1", "name", {"socket_path": "/tmp/x.sock", "bad_key": True})


def test_missing_socket_path_rejected() -> None:
    with pytest.raises(ValueError, match="socket_path"):
        CaptureConnector("s1", "name", {})


def test_is_connected_false_before_start() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        assert conn.is_connected() is False


async def test_start_creates_socket_file() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        assert Path(conn._socket_path).exists()
        await conn.stop()


async def test_stop_removes_socket_file() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        path = conn._socket_path
        await conn.stop()
        assert not Path(path).exists()


async def test_stop_without_start_is_noop() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.stop()  # must not raise


async def test_is_connected_after_start() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        assert conn.is_connected() is True
        await conn.stop()


async def test_is_connected_false_after_stop() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await conn.stop()
        assert conn.is_connected() is False


async def test_poll_messages_empty_when_not_connected() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        msgs = await conn.poll_messages()
        assert msgs == []


async def test_stdout_frame_updates_buffer() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(conn._socket_path, [_make_frame(CHANNEL_STDOUT, b"hello")])
        await asyncio.sleep(0.05)
        msgs = await conn.poll_messages()
        assert len(msgs) == 1
        assert msgs[0]["type"] == "term"
        assert "hello" in msgs[0]["data"]
        await conn.stop()


async def test_stdin_frame_increments_counter() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(conn._socket_path, [_make_frame(CHANNEL_STDIN, b"x")])
        await asyncio.sleep(0.05)
        await conn.poll_messages()
        analysis = await conn.get_analysis()
        assert "stdin_keystrokes=1" in analysis
        await conn.stop()


async def test_connect_frame_logs_address() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(
            conn._socket_path,
            [_make_frame(CHANNEL_CONNECT, b"192.168.1.1:8080")],
        )
        await asyncio.sleep(0.05)
        await conn.poll_messages()
        analysis = await conn.get_analysis()
        assert "192.168.1.1:8080" in analysis
        await conn.stop()


async def test_stats_frame_is_reported_without_reaching_the_screen() -> None:
    """The shim's own delivery counters, which are about capture and not output."""

    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(
            conn._socket_path,
            [_make_frame(CHANNEL_STATS, b"sent=12 busy=0 wouldblock=7 invalid=0 disabled=0")],
        )
        await asyncio.sleep(0.05)

        # Nothing to stream: a stats frame is not something the terminal drew.
        assert await conn.poll_messages() == []
        snapshot = await conn.get_snapshot()
        # Blank, not empty: a rendered screen is rows of nothing.
        assert strip_ansi(snapshot["screen"]).strip() == ""
        assert "wouldblock=7" in await conn.get_analysis()
        await conn.stop()


async def test_buffer_truncated_at_65536_chars() -> None:
    """Internal scroll-back buffer is capped at 65536; streaming data is unaffected."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(
            conn._socket_path,
            [_make_frame(CHANNEL_STDOUT, b"x" * 70000)],
        )
        await asyncio.sleep(0.05)
        await conn.poll_messages()
        # After draining, the internal buffer should be capped at 65536
        snap = await conn.get_snapshot()
        assert len(snap["screen"]) <= 65536
        await conn.stop()


async def test_handle_input_returns_empty() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        msgs = await conn.handle_input("ignored input")
        assert msgs == []
        await conn.stop()


async def test_get_snapshot_structure() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        snap = await conn.get_snapshot()
        assert snap["type"] == "snapshot"
        for key in ("screen", "cursor", "cols", "rows", "screen_hash"):
            assert key in snap, f"missing key: {key}"
        await conn.stop()


async def test_clear_resets_buffer() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(conn._socket_path, [_make_frame(CHANNEL_STDOUT, b"data")])
        await asyncio.sleep(0.05)
        await conn.poll_messages()
        msgs = await conn.clear()
        assert msgs[0]["type"] == "term"
        assert msgs[0].get("data") == ""
        await conn.stop()


async def test_set_mode_returns_hello() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        msgs = await conn.set_mode("open")
        types = [m["type"] for m in msgs]
        assert "worker_hello" in types
        await conn.stop()


@pytest.mark.parametrize("mode", ["hijack", "open"])
async def test_set_mode_announces_the_mode_it_was_given(mode: str) -> None:
    # The runtime calls set_mode(definition.input_mode) on start, and the hub
    # applies whatever the hello says. Answering "open" regardless meant a
    # session defined as hijack ran open: anyone could type, and no viewer
    # was ever offered the lease.
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, stdin_socket_path=str(Path(td) / "in.sock"))
        await conn.start()
        msgs = await conn.set_mode(mode)
        hello = next(m for m in msgs if m["type"] == "worker_hello")
        assert hello["input_mode"] == mode
        await conn.stop()


async def test_get_analysis_contains_socket_path() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        analysis = await conn.get_analysis()
        assert conn._socket_path in analysis


async def test_custom_cols_rows() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, cols=120, rows=40)
        await conn.start()
        assert conn._cols == 120
        assert conn._rows == 40
        await conn.stop()


async def test_handle_control_returns_empty() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        msgs = await conn.handle_control("any")
        assert msgs == []
        await conn.stop()


async def test_no_snapshot_when_no_stdout_frames() -> None:
    """CHANNEL_STDIN frames do not trigger snapshot emission."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(conn._socket_path, [_make_frame(CHANNEL_STDIN, b"k")])
        await asyncio.sleep(0.05)
        msgs = await conn.poll_messages()
        assert msgs == []
        await conn.stop()


def test_capture_register_import_error_silently_returns() -> None:
    """_register() returns silently when server package absent."""
    from provide.uterm.pty.capture_connector import _register

    with patch.dict(sys.modules, {"provide.uterm.server.connectors.registry": None}):
        _register()  # must not raise


def test_capture_register_success() -> None:
    """_register() calls register_connector when server package is available."""
    from types import ModuleType

    from provide.uterm.pty.capture_connector import CaptureConnector, _register

    fake_registry = ModuleType("provide.uterm.server.connectors.registry")
    registered: dict[str, object] = {}

    def _fake_register(name: str, cls: object) -> None:
        registered[name] = cls

    fake_registry.register_connector = _fake_register  # type: ignore[attr-defined]

    with patch.dict(
        sys.modules,
        {"provide.uterm.server.connectors.registry": fake_registry},
    ):
        _register()

    assert registered.get("pty_capture") is CaptureConnector


async def test_stop_closes_stdin_writer() -> None:
    """stop() closes the stdin stream writer and clears it."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        writer = _mock_writer()
        conn._stdin_writer = writer
        await conn.stop()
        writer.close.assert_called_once()
        writer.wait_closed.assert_awaited_once()
        assert conn._stdin_writer is None


async def test_stop_stdin_writer_wait_closed_oserror_ignored() -> None:
    """stop() ignores an OSError from the stdin writer's wait_closed()."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        conn._stdin_writer = _mock_writer(wait_closed_error=True)
        await conn.stop()  # must not raise
        assert conn._stdin_writer is None


async def test_connect_frame_followed_by_more_frames_loops() -> None:
    """CONNECT frame followed by more frames covers the loop-continue branch."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _send_frames(
            conn._socket_path,
            [
                _make_frame(CHANNEL_CONNECT, b"10.0.0.1:80"),
                _make_frame(CHANNEL_STDOUT, b"hello"),
            ],
        )
        await asyncio.sleep(0.05)
        msgs = await conn.poll_messages()
        assert any(m.get("type") == "term" for m in msgs)
        analysis = await conn.get_analysis()
        assert "10.0.0.1:80" in analysis
        await conn.stop()


async def test_connect_log_truncated_at_100() -> None:
    """connect_log is truncated to last 100 entries when it exceeds 100."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        # Send 102 CONNECT frames via separate connections to avoid overwhelming it
        for i in range(102):
            await _send_frames(
                conn._socket_path,
                [_make_frame(CHANNEL_CONNECT, f"1.2.3.4:{i}".encode())],
            )
        await asyncio.sleep(0.15)
        await conn.poll_messages()
        assert len(conn._connect_log) <= 100
        await conn.stop()


async def test_handle_input_forwards_to_stdin_socket() -> None:
    """handle_input() forwards typed bytes to the stdin socket over an asyncio stream."""
    with tempfile.TemporaryDirectory() as td:
        stdin_sock_path = str(Path(td) / "stdin.sock")
        received: list[bytes] = []
        got = asyncio.Event()

        async def _on_conn(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            received.append(await reader.read(64))
            writer.close()
            got.set()

        server = await asyncio.start_unix_server(_on_conn, path=stdin_sock_path)
        try:
            conn = _make_connector(td, stdin_socket_path=stdin_sock_path)
            await conn.start()
            assert await conn.handle_input("hello\n") == []
            await asyncio.wait_for(got.wait(), 2.0)
            await conn.stop()
        finally:
            server.close()
            await server.wait_closed()
        assert received and received[0] == b"hello\n"


async def test_typing_into_a_program_that_is_gone_leaves_its_last_output_to_be_shown() -> None:
    """A keystroke that reaches nobody ends no capture session, so what waits is read by the next poll."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, stdin_socket_path=str(Path(td) / "absent.sock"))
        await conn.start()
        await _send_frames(conn._socket_path, [_make_frame(CHANNEL_STDOUT, b"last words")])
        await asyncio.sleep(0.05)
        await conn.handle_input("x")
        assert conn.is_connected()
        assert [msg["data"] for msg in await conn.poll_messages()] == ["last words"]
        await conn.stop()


async def test_forward_stdin_connect_failure_returns() -> None:
    """No listener at the stdin path → open_unix_connection raises → forward returns cleanly."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, stdin_socket_path=str(Path(td) / "absent.sock"))
        await conn.start()
        await conn.handle_input("x")  # connect fails (no server) → OSError → return
        assert conn._stdin_writer is None
        await conn.stop()


async def test_forward_stdin_reuses_existing_writer() -> None:
    """A live writer is reused: no new connection is opened for the next keystroke."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, stdin_socket_path=str(Path(td) / "s.sock"))
        writer = _mock_writer()
        conn._stdin_writer = writer
        with patch(
            "provide.uterm.pty.capture_connector.asyncio.open_unix_connection",
            new=AsyncMock(),
        ) as open_conn:
            await conn._forward_stdin(b"abc")
        open_conn.assert_not_called()  # existing writer reused
        writer.write.assert_called_once_with(b"abc")
        writer.drain.assert_awaited_once()
        assert conn._stdin_writer is writer


async def test_forward_stdin_reconnects_on_drain_error() -> None:
    """A drain failure tears down the writer and retries once on a fresh connection."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, stdin_socket_path=str(Path(td) / "s.sock"))
        broken, fresh = _mock_writer(drain_error=True), _mock_writer()
        with patch(
            "provide.uterm.pty.capture_connector.asyncio.open_unix_connection",
            new=AsyncMock(side_effect=[(MagicMock(), broken), (MagicMock(), fresh)]),
        ):
            await conn._forward_stdin(b"data")
        broken.write.assert_called_once_with(b"data")
        broken.close.assert_called_once()  # broken writer torn down
        fresh.write.assert_called_once_with(b"data")  # retried on the new writer
        assert conn._stdin_writer is fresh


async def test_forward_stdin_both_attempts_fail_exhausts_loop() -> None:
    """Both attempts' drains fail → the retry loop exhausts and leaves no writer."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, stdin_socket_path=str(Path(td) / "s.sock"))
        w1, w2 = _mock_writer(drain_error=True), _mock_writer(drain_error=True)
        with patch(
            "provide.uterm.pty.capture_connector.asyncio.open_unix_connection",
            new=AsyncMock(side_effect=[(MagicMock(), w1), (MagicMock(), w2)]),
        ):
            await conn._forward_stdin(b"x")
        w1.close.assert_called_once()
        w2.close.assert_called_once()
        assert conn._stdin_writer is None


async def test_poll_messages_unknown_channel_loops() -> None:
    """Unknown channel frames are silently ignored and the loop continues."""
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()

        # Send an unknown channel (0xFF) followed by a STDOUT frame
        unknown_frame = _make_frame(0xFF, b"ignored")
        stdout_frame = _make_frame(CHANNEL_STDOUT, b"visible")
        await _send_frames(
            conn._socket_path,
            [unknown_frame, stdout_frame],
        )
        await asyncio.sleep(0.05)
        msgs = await conn.poll_messages()
        assert any(m.get("type") == "term" for m in msgs)
        await conn.stop()


def test_snapshot_survives_the_hub_frame_builder() -> None:
    """A snapshot the hub refuses is a hijacked terminal that never paints.

    The builder validates the wire contract, and a frame it rejects is dropped
    at debug level — so a shape error here is invisible in the logs and shows
    up only as a blank browser terminal.
    """

    from provide.uterm.server.bridge.routes.websockets_worker import _build_worker_frame

    connector = CaptureConnector("s", "d", {"socket_path": "/tmp/probe.sock"})
    connector._ingest_stdout(b"CHOOSE A DOOR")

    frame = _build_worker_frame("snapshot", connector._snapshot())

    assert "CHOOSE A DOOR" in strip_ansi(frame["screen"])
    assert frame["prompt_detected"] is None
    assert frame["cursor"] == {"x": 13, "y": 0}


# ---------------------------------------------------------------------------
# The snapshot is the screen, not the output history
#
# A captured program's output is a stream of edits to a screen. Keeping the
# last 64 KiB of that stream as "the screen" meant a full-screen program that
# redraws one line -- a blinking cursor, a clock -- pushed everything else out
# within a minute, and a snapshot, a replay frame, or the annotation detector
# saw that one line hundreds of times. The connector now renders the stream
# through the terminal emulator and serves the screen it produces.
# ---------------------------------------------------------------------------


async def _feed(conn: CaptureConnector, *chunks: bytes) -> None:
    await _send_frames(conn._socket_path, [_make_frame(CHANNEL_STDOUT, chunk) for chunk in chunks])
    await asyncio.sleep(0.05)
    await conn.poll_messages()


async def test_snapshot_is_the_rendered_screen_not_the_output_history() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _feed(conn, b"\x1b[2J\x1b[1;1Hold screen", b"\x1b[2J\x1b[1;1Hnew screen")
        plain = strip_ansi((await conn.get_snapshot())["screen"])
        assert "new screen" in plain
        assert "old screen" not in plain
        await conn.stop()


async def test_redrawing_one_line_cannot_push_the_rest_of_the_screen_out() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td, cols=80, rows=24)
        await conn.start()
        blinks = b"".join(b"\x1b[20;1Hblink %d" % (n % 2) for n in range(10_000))
        assert len(blinks) > 65536
        await _feed(conn, b"\x1b[2J\x1b[5;1HMESSAGE ON ROW FIVE", blinks)
        plain = strip_ansi((await conn.get_snapshot())["screen"])
        assert "MESSAGE ON ROW FIVE" in plain
        await conn.stop()


async def test_snapshot_keeps_colour_and_reports_the_real_cursor() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _feed(conn, b"\x1b[38;2;255;176;0mAMBER\x1b[0m\x1b[3;7H")
        snap = await conn.get_snapshot()
        assert "AMBER" in strip_ansi(snap["screen"])
        assert "\x1b[" in snap["screen"]
        assert snap["cursor"] == {"x": 6, "y": 2}
        await conn.stop()


async def test_clear_also_clears_the_rendered_screen() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _feed(conn, b"stale")
        await conn.clear()
        assert "stale" not in strip_ansi((await conn.get_snapshot())["screen"])
        await conn.stop()


async def test_without_the_emulator_the_snapshot_falls_back_to_the_output_tail(monkeypatch) -> None:
    # pyte is the provide-uterm[emulator] extra; a deployment without it keeps
    # the old behaviour rather than failing to start a capture session.
    monkeypatch.setitem(sys.modules, "provide.uterm.emulator", None)
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        assert conn._emulator is None
        await conn.start()
        await _feed(conn, b"plain tail")
        assert "plain tail" in (await conn.get_snapshot())["screen"]
        await conn.clear()
        assert (await conn.get_snapshot())["screen"] == ""
        await conn.stop()


# ---------------------------------------------------------------------------
# Reconfiguring a running capture session
#
# Who creates a capture session (PAM) knows only the socket the shim writes
# to; the keystroke socket and the size come later, from whoever owns the
# session. Applying them used to need a restart, and a restart closes the
# capture socket under the program writing to it.
# ---------------------------------------------------------------------------


async def test_a_running_session_takes_its_keyboard_without_a_restart() -> None:
    with tempfile.TemporaryDirectory() as td:
        stdin_sock_path = str(Path(td) / "stdin.sock")
        received: list[bytes] = []
        got = asyncio.Event()

        async def _on_conn(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            received.append(await reader.read(64))
            writer.close()
            got.set()

        server = await asyncio.start_unix_server(_on_conn, path=stdin_sock_path)
        try:
            conn = _make_connector(td)
            await conn.start()
            capture = conn._capture
            assert conn.reconfigure(
                {"socket_path": conn._socket_path, "stdin_socket_path": stdin_sock_path, "cols": 132, "rows": 40}
            )
            # Same capture socket: nothing was rebound under the writer.
            assert conn._capture is capture
            await conn.handle_input("w")
            await asyncio.wait_for(got.wait(), 2.0)
            snap = await conn.get_snapshot()
            assert (snap["cols"], snap["rows"]) == (132, 40)
            assert len(strip_ansi(snap["screen"]).split("\n")) == 40
            await conn.stop()
        finally:
            server.close()
            await server.wait_closed()
        assert received == [b"w"]


async def test_a_new_capture_socket_cannot_be_applied_live() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        assert conn.reconfigure({"socket_path": str(Path(td) / "other.sock")}) is False
        assert conn._socket_path.endswith("cap.sock")
        await conn.stop()


def test_reconfigure_rejects_what_the_constructor_would() -> None:
    conn = CaptureConnector("s", "d", {"socket_path": "/tmp/cap.sock"})
    with pytest.raises(ValueError):
        conn.reconfigure({"socket_path": "/tmp/cap.sock", "bogus": 1})


@pytest.mark.parametrize(
    "bad",
    [
        {"cols": "wide"},
        {"rows": None},
        {"connect_timeout_s": "soon"},
    ],
)
def test_a_rejected_reconfigure_changes_nothing(bad: dict[str, object]) -> None:
    # Every check runs before any state changes: a value the connector cannot
    # parse leaves the keystroke socket, its open connection and the size alone.
    conn = CaptureConnector("s", "d", {"socket_path": "/tmp/cap.sock", "stdin_socket_path": "/tmp/old.sock"})
    writer = MagicMock()
    conn._stdin_writer = writer
    with pytest.raises((ValueError, TypeError)):
        conn.reconfigure({"socket_path": "/tmp/cap.sock", "stdin_socket_path": "/tmp/new.sock", **bad})
    assert conn._stdin_socket_path == "/tmp/old.sock"
    assert conn._stdin_writer is writer
    writer.close.assert_not_called()
    assert (conn._cols, conn._rows) == (80, 24)


def test_a_bad_size_is_rejected_even_with_a_new_capture_socket() -> None:
    # Answering False would store a config the next start() cannot build from.
    conn = CaptureConnector("s", "d", {"socket_path": "/tmp/cap.sock"})
    with pytest.raises(ValueError):
        conn.reconfigure({"socket_path": "/tmp/other.sock", "cols": "wide"})


def test_reconfigure_with_nothing_new_changes_nothing() -> None:
    conn = CaptureConnector("s", "d", {"socket_path": "/tmp/cap.sock", "stdin_socket_path": "/tmp/in.sock"})
    writer = MagicMock()
    conn._stdin_writer = writer
    assert conn.reconfigure({"socket_path": "/tmp/cap.sock", "stdin_socket_path": "/tmp/in.sock"})
    # Same keystroke socket: the open connection to it is kept.
    assert conn._stdin_writer is writer
    writer.close.assert_not_called()


def test_a_new_keystroke_socket_drops_the_connection_to_the_old_one() -> None:
    conn = CaptureConnector("s", "d", {"socket_path": "/tmp/cap.sock", "stdin_socket_path": "/tmp/old.sock"})
    writer = MagicMock()
    conn._stdin_writer = writer
    assert conn.reconfigure({"socket_path": "/tmp/cap.sock", "stdin_socket_path": "/tmp/new.sock"})
    writer.close.assert_called_once()
    assert conn._stdin_writer is None


def test_a_resize_without_the_emulator_still_records_the_size(monkeypatch) -> None:
    monkeypatch.setitem(sys.modules, "provide.uterm.emulator", None)
    conn = CaptureConnector("s", "d", {"socket_path": "/tmp/cap.sock"})
    assert conn.reconfigure({"socket_path": "/tmp/cap.sock", "cols": 100, "rows": 30})
    assert (conn._cols, conn._rows) == (100, 30)


async def test_a_resize_redraws_what_the_program_drew_for_that_size() -> None:
    # PAM creates the session before anyone knows its size, so the screen starts
    # at the default 80x24 while the program draws for its real one. Resizing
    # the emulator afterwards cannot recover what was clipped; replaying what was
    # drawn since the last clear, at the right size, can.
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _feed(conn, b"\x1b[?1049h\x1b[2J\x1b[1;1HTOP OF THE DECK\x1b[30;90HDEEP IN THE DECK")
        assert conn.reconfigure({"socket_path": conn._socket_path, "cols": 120, "rows": 40})
        rows = strip_ansi((await conn.get_snapshot())["screen"]).split("\n")
        assert rows[0].startswith("TOP OF THE DECK")
        assert rows[29][89:].startswith("DEEP IN THE DECK")
        await conn.stop()


async def test_only_output_since_the_last_clear_is_replayed() -> None:
    with tempfile.TemporaryDirectory() as td:
        conn = _make_connector(td)
        await conn.start()
        await _feed(conn, b"\x1b[2J\x1b[1;1HOLD SCREEN", b"\x1b[2J\x1b[1;1HNEW SCREEN")
        conn.reconfigure({"socket_path": conn._socket_path, "cols": 100, "rows": 30})
        plain = strip_ansi((await conn.get_snapshot())["screen"])
        assert "NEW SCREEN" in plain and "OLD SCREEN" not in plain
        await conn.stop()


# ---------------------------------------------------------------------------
# The geometry channel
#
# Whoever owns the pty (a supervisor, never the LD_PRELOAD shim, which cannot
# see a resize) says what size the terminal is: CHANNEL_GEOMETRY, payload >HH
# cols, rows. The connector applies it as reconfigure does -- re-emulating what
# was drawn since the last clear -- and repaints at once with a snapshot, which
# is how every viewer learns the new size.
# ---------------------------------------------------------------------------

_BEHAVIOR_VECTORS = Path(__file__).resolve().parent / "testdata" / "behavior_vectors.json"


class _FakeCapture:
    """A capture socket that hands back the frames it was given, then nothing."""

    def __init__(self, frames: list[CaptureFrame]) -> None:
        self._frames = list(frames)

    def read_nowait(self) -> CaptureFrame | None:
        return self._frames.pop(0) if self._frames else None


def _fed(frames: list[CaptureFrame]) -> CaptureConnector:
    connector = CaptureConnector("s", "s", {"socket_path": "/tmp/unused.sock", "cols": 80, "rows": 24})
    connector._emulator = _make_emulator(80, 24)
    connector._connected = True
    connector._capture = _FakeCapture(frames)  # type: ignore[assignment]  # ty:ignore[invalid-assignment]
    return connector


async def test_a_geometry_frame_resizes_the_session_and_repaints_it() -> None:
    connector = _fed(
        [
            CaptureFrame(CHANNEL_STDOUT, b"\x1b[2J\x1b[H" + b"x" * 90),
            CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40)),
        ]
    )
    messages = await connector.poll_messages()
    # The output first, so a viewer streaming it is not handed it after the
    # repaint that already contains it.
    assert [m["type"] for m in messages] == ["term", "snapshot"]
    snapshot = messages[-1]
    assert (snapshot["cols"], snapshot["rows"]) == (100, 40)
    # Ninety columns wrapped at 80; redrawn at 100 they fit on the first row.
    assert strip_ansi(snapshot["screen"]).split("\n")[0].rstrip() == "x" * 90
    assert (await connector.get_snapshot())["cols"] == 100


async def test_a_geometry_frame_alone_still_repaints() -> None:
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(132, 50))])
    messages = await connector.poll_messages()
    assert [(m["type"], m["cols"], m["rows"]) for m in messages] == [("snapshot", 132, 50)]


async def test_the_same_size_again_repaints_nothing() -> None:
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(80, 24))])
    assert await connector.poll_messages() == []


async def test_only_the_last_of_several_sizes_is_painted() -> None:
    connector = _fed(
        [
            CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40)),
            CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(120, 30)),
        ]
    )
    messages = await connector.poll_messages()
    assert [(m["type"], m["cols"], m["rows"]) for m in messages] == [("snapshot", 120, 30)]


@pytest.mark.parametrize(
    "payload",
    [
        b"",
        b"\x00\x64\x00",
        b"\x00\x64\x00\x28\x00",
        GEOMETRY.pack(1001, 40),
        GEOMETRY.pack(40, 1001),
        GEOMETRY.pack(0, 40),
    ],
)
async def test_a_malformed_geometry_frame_is_ignored(payload: bytes) -> None:
    assert parse_geometry(payload) is None
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, payload)])
    assert await connector.poll_messages() == []
    assert (connector._cols, connector._rows) == (80, 24)


def test_a_geometry_frame_without_the_emulator_still_records_the_size(monkeypatch) -> None:
    monkeypatch.setitem(sys.modules, "provide.uterm.emulator", None)
    connector = CaptureConnector("s", "s", {"socket_path": "/tmp/unused.sock"})
    connector._connected = True
    connector._capture = _FakeCapture([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40))])  # type: ignore[assignment]  # ty:ignore[invalid-assignment]
    messages = asyncio.run(connector.poll_messages())
    assert [(m["type"], m["cols"], m["rows"]) for m in messages] == [("snapshot", 100, 40)]


def _geometry_vectors() -> list[dict]:
    return json.loads(_BEHAVIOR_VECTORS.read_text(encoding="utf-8"))["capture_geometry_frame"]


@pytest.mark.parametrize("case", _geometry_vectors(), ids=lambda case: case["name"])
async def test_the_shared_geometry_vectors(case: dict) -> None:
    """spec/behavior_vectors.json, which Go and TypeScript replay too."""

    raw = bytes.fromhex(case["frame"])
    channel, length = struct.unpack(">BI", raw[:5])
    assert channel == CHANNEL_GEOMETRY and length == len(raw) - 5
    connector = _fed([CaptureFrame(channel, raw[5:])])
    messages = await connector.poll_messages()
    if case["size"] is None:
        assert messages == []
        assert (connector._cols, connector._rows) == (80, 24)
    else:
        expected = (case["size"]["cols"], case["size"]["rows"])
        assert [(m["type"], m["cols"], m["rows"]) for m in messages] == [("snapshot", *expected)]


async def test_output_after_a_geometry_frame_lands_at_the_new_size() -> None:
    connector = _fed(
        [
            CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40)),
            CaptureFrame(CHANNEL_STDOUT, b"\x1b[2J\x1b[H" + b"y" * 95),
        ]
    )
    messages = await connector.poll_messages()
    assert [m["type"] for m in messages] == ["term", "snapshot"]
    assert strip_ansi(messages[-1]["screen"]).split("\n")[0].rstrip() == "y" * 95


async def test_a_burst_of_sizes_replays_the_screen_once(monkeypatch) -> None:
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(cols, 40)) for cols in range(81, 181)])
    applied: list[tuple[int, int]] = []
    original = connector._apply_size
    monkeypatch.setattr(connector, "_apply_size", lambda c, r: (applied.append((c, r)), original(c, r)))
    messages = await connector.poll_messages()
    assert applied == [(180, 40)]
    assert [(m["cols"], m["rows"]) for m in messages] == [(180, 40)]


async def test_a_size_there_and_back_in_one_poll_repaints_nothing() -> None:
    connector = _fed(
        [
            CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40)),
            CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(80, 24)),
        ]
    )
    assert await connector.poll_messages() == []


async def test_a_patch_that_only_carries_the_old_size_keeps_the_geometry() -> None:
    # The stored definition still says 80x24 after a geometry frame: a PATCH
    # replacing the config for another reason (a keystroke socket) must not set
    # the terminal back to the size the pty owner has since corrected.
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40))])
    await connector.poll_messages()
    stale = {"socket_path": "/tmp/unused.sock", "cols": 80, "rows": 24, "stdin_socket_path": "/tmp/in.sock"}
    assert connector.reconfigure(stale)
    assert (connector._cols, connector._rows) == (100, 40)
    assert connector._stdin_socket_path == "/tmp/in.sock"


async def test_a_patch_that_changes_the_size_still_applies_after_a_geometry_frame() -> None:
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40))])
    await connector.poll_messages()
    assert connector.reconfigure({"socket_path": "/tmp/unused.sock", "cols": 120, "rows": 30})
    assert (connector._cols, connector._rows) == (120, 30)


async def test_a_patch_naming_the_size_geometry_already_set_redraws_nothing() -> None:
    connector = _fed([CaptureFrame(CHANNEL_GEOMETRY, GEOMETRY.pack(100, 40))])
    await connector.poll_messages()
    emulator = connector._emulator
    assert connector.reconfigure({"socket_path": "/tmp/unused.sock", "cols": 100, "rows": 40})
    assert connector._emulator is emulator
    # And the config now names 100x40, so naming 80x24 again is a real change.
    assert connector.reconfigure({"socket_path": "/tmp/unused.sock", "cols": 80, "rows": 24})
    assert (connector._cols, connector._rows) == (80, 24)


# ---------------------------------------------------------------------------
# The input channel (0x06)
#
# A producer that can deliver keystrokes (a supervisor) announces its keystroke
# socket's path on 0x06. The connector validates the path (convention: the
# capture socket with .sock replaced by .stdin.sock), the peer (SO_PEERCRED pid
# must be the login's pid or a descendant), and then sets stdin_socket_path in
# place, as reconfigure does. An admin-set path in the config wins over any
# announcement. (Decision 2 of the capture-session-ownership ARD.)
# ---------------------------------------------------------------------------

# A session id the login-pid parser accepts: pam-alice-capture-<pid>-<tag>.
_PAM_SESSION_ID = "pam-alice-capture-1234-98765"
# The capture socket path that matches that session id.
_PAM_CAP_SOCKET = "/run/uterm-cap-1234.sock"
# The stdin socket the convention allows for that capture socket.
_PAM_STDIN_SOCKET = "/run/uterm-cap-1234.stdin.sock"


def _fed_input(
    frames: list[CaptureFrame],
    *,
    session_id: str = _PAM_SESSION_ID,
    socket_path: str = _PAM_CAP_SOCKET,
    config_stdin_socket_path: str | None = None,
) -> CaptureConnector:
    """A connector fed by _FakeCapture, with a PAM-style session id."""
    cfg: dict[str, object] = {"socket_path": socket_path, "cols": 80, "rows": 24}
    if config_stdin_socket_path is not None:
        cfg["stdin_socket_path"] = config_stdin_socket_path
    connector = CaptureConnector(session_id, "s", cfg)
    connector._emulator = _make_emulator(80, 24)
    connector._connected = True
    connector._capture = _FakeCapture(frames)  # type: ignore[assignment]  # ty:ignore[invalid-assignment]
    return connector


# ── helper functions ─────────────────────────────────────────────────────────


def test_login_pid_from_session_id_extracts_pid() -> None:
    assert _login_pid_from_session_id("pam-alice-capture-1234-98765") == 1234


def test_login_pid_from_session_id_returns_none_for_non_pam() -> None:
    assert _login_pid_from_session_id("scratch-1") is None


def test_expected_stdin_socket_path_replaces_sock_suffix() -> None:
    assert _expected_stdin_socket_path("/run/uterm-cap-12345.sock") == "/run/uterm-cap-12345.stdin.sock"


def test_expected_stdin_socket_path_appends_when_no_sock_suffix() -> None:
    assert _expected_stdin_socket_path("/run/cap") == "/run/cap.stdin.sock"


def test_is_descendant_of_self_is_true() -> None:
    assert _is_descendant_of(1234, 1234) is True


def test_is_descendant_of_returns_false_when_proc_unavailable() -> None:
    # /proc is unavailable on macOS; on Linux we can verify the function returns
    # False when the stat file is missing (a pid that does not exist).
    assert _is_descendant_of(99999999, 1234) is False


# ── 0x06 handling in poll_messages ───────────────────────────────────────────


async def test_input_frame_with_valid_path_sets_stdin_socket_path() -> None:
    """A 0x06 frame with the right path and a valid peer sets stdin_socket_path."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, _PAM_STDIN_SOCKET.encode(), peer_pid=1234)])
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    assert connector._stdin_socket_path == _PAM_STDIN_SOCKET


async def test_input_frame_with_wrong_path_is_refused() -> None:
    """A 0x06 frame whose path does not match the convention is refused."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, b"/run/evil.sock", peer_pid=1234)])
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    assert connector._stdin_socket_path is None


async def test_input_frame_with_empty_payload_withdraws_path() -> None:
    """An empty 0x06 payload withdraws the path (clears it)."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, b"", peer_pid=1234)])
    connector._stdin_socket_path = "/run/old.stdin.sock"
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    assert connector._stdin_socket_path is None


async def test_input_frame_with_peer_pid_none_is_refused() -> None:
    """A 0x06 frame with peer_pid=None (macOS, no SO_PEERCRED) is refused."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, _PAM_STDIN_SOCKET.encode(), peer_pid=None)])
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    assert connector._stdin_socket_path is None


async def test_input_frame_with_peer_mismatch_is_refused() -> None:
    """A 0x06 frame whose peer_pid is not the login pid or a descendant is refused."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, _PAM_STDIN_SOCKET.encode(), peer_pid=9999)])
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=False):
        await connector.poll_messages()
    assert connector._stdin_socket_path is None


_CAPTURE_CONFIG: dict[str, object] = {"socket_path": _PAM_CAP_SOCKET, "cols": 80, "rows": 24}


async def _announced() -> CaptureConnector:
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, _PAM_STDIN_SOCKET.encode(), peer_pid=1234)])
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    connector._stdin_writer = MagicMock()
    return connector


async def test_a_new_size_leaves_the_announced_path() -> None:
    connector = await _announced()
    writer = connector._stdin_writer
    assert connector.reconfigure({**_CAPTURE_CONFIG, "cols": 132}) is True
    assert connector._cols == 132
    assert connector._stdin_socket_path == _PAM_STDIN_SOCKET
    assert connector._stdin_writer is writer


async def test_a_path_from_the_config_replaces_the_announced_one_until_it_is_cleared() -> None:
    connector = await _announced()
    writer = connector._stdin_writer
    assert connector.reconfigure({**_CAPTURE_CONFIG, "stdin_socket_path": "/run/admin.sock"}) is True
    assert connector._stdin_socket_path == "/run/admin.sock"
    assert writer is not None
    writer.close.assert_called_once_with()  # ty:ignore[unresolved-attribute]
    assert connector._stdin_writer is None
    assert connector.reconfigure(_CAPTURE_CONFIG) is True
    assert connector._stdin_socket_path is None


async def test_input_frame_admin_set_path_wins_over_announcement() -> None:
    """A stdin_socket_path set in the config wins over a 0x06 announcement."""
    admin_path = "/run/admin-set.stdin.sock"
    connector = _fed_input(
        [CaptureFrame(CHANNEL_INPUT, _PAM_STDIN_SOCKET.encode(), peer_pid=1234)],
        config_stdin_socket_path=admin_path,
    )
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    # The admin-set path is unchanged.
    assert connector._stdin_socket_path == admin_path


async def test_input_frame_malformed_payload_is_ignored() -> None:
    """A 0x06 frame with a relative path is ignored (parse returns None)."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, b"relative/path", peer_pid=1234)])
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    assert connector._stdin_socket_path is None


async def test_input_frame_closes_existing_stdin_writer_when_path_changes() -> None:
    """A 0x06 frame that sets a new path closes the existing stdin writer."""
    connector = _fed_input([CaptureFrame(CHANNEL_INPUT, _PAM_STDIN_SOCKET.encode(), peer_pid=1234)])
    # Simulate an open stdin writer from a previous connection.
    connector._stdin_writer = MagicMock()
    connector._stdin_writer.close = MagicMock()
    with patch("provide.uterm.pty.capture_connector._is_descendant_of", return_value=True):
        await connector.poll_messages()
    assert connector._stdin_socket_path == _PAM_STDIN_SOCKET
    assert connector._stdin_writer is None  # closed and cleared


# ── shared vectors for parse_input_path ──────────────────────────────────────


def _input_vectors() -> list[dict]:
    return json.loads(_BEHAVIOR_VECTORS.read_text(encoding="utf-8"))["capture_input_frame"]


@pytest.mark.parametrize("case", _input_vectors(), ids=lambda case: case["name"])
def test_the_shared_input_vectors(case: dict) -> None:
    """spec/behavior_vectors.json, which Go and TypeScript replay too.

    The vectors hold parse_input_path (the parser) to the same shapes across
    ports. The connector's convention check and peer-pid check are tested
    separately above; these vectors test the parser only.
    """
    raw = bytes.fromhex(case["frame"])
    channel, length = struct.unpack(">BI", raw[:5])
    assert channel == CHANNEL_INPUT and length == len(raw) - 5
    assert parse_input_path(raw[5:]) == case["path"]
