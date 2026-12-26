#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for provide.uterm.shell.terminal._connector — UshellConnector."""

import asyncio
from unittest.mock import AsyncMock, patch

import pytest

from provide.uterm.shell._output import BANNER, PROMPT
from provide.uterm.shell.commands import AnimatedResult
from provide.uterm.shell.terminal._connector import UshellConnector

# ---------------------------------------------------------------------------
# Lifecycle
# ---------------------------------------------------------------------------


async def test_start_sets_connected():
    conn = UshellConnector("test-session")
    assert not conn.is_connected()
    await conn.start()
    assert conn.is_connected()


async def test_stop_clears_connected():
    conn = UshellConnector("test-session")
    await conn.start()
    await conn.stop()
    assert not conn.is_connected()


async def test_default_session_id():
    conn = UshellConnector()
    assert conn._session_id == ""
    assert conn._display_name == ""


async def test_display_name_defaults_to_session_id():
    conn = UshellConnector("my-id")
    assert conn._display_name == "my-id"


async def test_display_name_override():
    conn = UshellConnector("my-id", display_name="Pretty Name")
    assert conn._display_name == "Pretty Name"


# ---------------------------------------------------------------------------
# poll_messages
# ---------------------------------------------------------------------------


async def test_poll_messages_not_connected():
    conn = UshellConnector("s1")
    frames = await conn.poll_messages()
    assert frames == []


async def test_poll_messages_connected():
    conn = UshellConnector("s1")
    await conn.start()
    frames = await conn.poll_messages()
    assert len(frames) == 2
    # first: worker_hello
    assert frames[0]["type"] == "worker_hello"
    assert frames[0]["input_mode"] == "open"
    # second: banner + prompt
    assert frames[1]["type"] == "term"
    assert BANNER in frames[1]["data"]
    assert PROMPT in frames[1]["data"]


# ---------------------------------------------------------------------------
# handle_input
# ---------------------------------------------------------------------------


async def test_handle_input_printable_echo():
    conn = UshellConnector("s1")
    await conn.start()
    frames = await conn.handle_input("abc")
    assert len(frames) == 1
    assert frames[0]["data"] == "abc"


async def test_handle_input_enter_dispatches():
    conn = UshellConnector("s1")
    await conn.start()
    frames = await conn.handle_input("help\r")
    # echo frame + command output frame(s)
    assert len(frames) >= 2
    data_all = " ".join(f["data"] for f in frames)
    assert "ushell commands" in data_all


async def test_handle_input_no_echo_no_completed():
    # control byte that produces no echo and no completed line
    conn = UshellConnector("s1")
    await conn.start()
    frames = await conn.handle_input("\x01")  # Ctrl+A — ignored
    assert frames == []


async def test_handle_input_ctrl_c():
    conn = UshellConnector("s1")
    await conn.start()
    frames = await conn.handle_input("\x03")
    # echo (^C\r\n) + dispatch (prompt only)
    data_all = " ".join(f["data"] for f in frames)
    assert "^C" in data_all


# ---------------------------------------------------------------------------
# handle_control
# ---------------------------------------------------------------------------


async def test_handle_control_returns_empty():
    conn = UshellConnector("s1")
    assert await conn.handle_control("pause") == []
    assert await conn.handle_control("resume") == []
    assert await conn.handle_control("step") == []


# ---------------------------------------------------------------------------
# get_snapshot
# ---------------------------------------------------------------------------


async def test_get_snapshot_structure():
    conn = UshellConnector("my-session")
    await conn.start()
    snap = await conn.get_snapshot()
    assert snap["type"] == "snapshot"
    assert "my-session" in snap["screen"]
    assert isinstance(snap["cursor"], dict)
    assert snap["cols"] == 80
    assert snap["rows"] == 24
    assert snap["cursor_at_end"] is True
    assert snap["has_trailing_space"] is False
    assert "ts" in snap
    assert "screen_hash" in snap
    assert "prompt_detected" in snap


async def test_get_snapshot_cursor_updates_with_input():
    conn = UshellConnector("s1")
    await conn.start()
    await conn.handle_input("hello")
    snap = await conn.get_snapshot()
    # cursor x should reflect prompt width + len("hello")
    assert snap["cursor"]["x"] == len(PROMPT) + 5


async def test_get_snapshot_reflects_last_command_output():
    # After a command runs, the snapshot must show that output (the last
    # full-screen frame), not the bare prompt — otherwise a browser/RFB viewer
    # connecting after a `render` scene sees only `ushell …>` (the hub caches
    # this snapshot as last_snapshot for late joiners).
    conn = UshellConnector("s1")
    await conn.start()
    await conn.handle_input("help\r")
    snap = await conn.get_snapshot()
    assert "ushell commands" in snap["screen"]


async def test_get_snapshot_falls_back_to_prompt_before_any_output():
    # A fresh session that has produced no full-screen frame shows the prompt.
    conn = UshellConnector("fresh-session")
    await conn.start()
    snap = await conn.get_snapshot()
    assert "fresh-session" in snap["screen"]
    assert snap["screen"].endswith(PROMPT)


# ---------------------------------------------------------------------------
# get_analysis
# ---------------------------------------------------------------------------


async def test_get_analysis_structure():
    conn = UshellConnector("s1")
    await conn.start()
    analysis = await conn.get_analysis()
    assert "[ushell analysis" in analysis
    assert "connected: True" in analysis
    assert "current_line:" in analysis


async def test_get_analysis_not_connected():
    conn = UshellConnector("s1")
    analysis = await conn.get_analysis()
    assert "connected: False" in analysis


# ---------------------------------------------------------------------------
# clear
# ---------------------------------------------------------------------------


async def test_clear_returns_clear_frame():
    conn = UshellConnector("s1")
    await conn.start()
    await conn.handle_input("some text")
    frames = await conn.clear()
    assert len(frames) == 1
    assert "\x1b[2J" in frames[0]["data"]
    # line buffer should be cleared
    assert conn._buf.current_line() == ""


# ---------------------------------------------------------------------------
# set_mode
# ---------------------------------------------------------------------------


async def test_set_mode_returns_worker_hello():
    conn = UshellConnector("s1")
    frames = await conn.set_mode("hijack")
    assert len(frames) == 1
    assert frames[0]["type"] == "worker_hello"
    assert frames[0]["input_mode"] == "hijack"


async def test_set_mode_open():
    conn = UshellConnector("s1")
    frames = await conn.set_mode("open")
    assert frames[0]["input_mode"] == "open"


# ---------------------------------------------------------------------------
# config param (unused but should not crash)
# ---------------------------------------------------------------------------


async def test_config_param_accepted():
    conn = UshellConnector("s1", config={"unused": True})
    await conn.start()
    assert conn.is_connected()


# ---------------------------------------------------------------------------
# extra_ctx propagation (mutation killers)
# ---------------------------------------------------------------------------


async def test_extra_ctx_visible_in_env_command():
    # Kills mutmut_13/17: ctx=None means self._ctx is None; env calls
    # self._ctx.get(...) which raises AttributeError on None.
    conn = UshellConnector("s1", extra_ctx={"MY_KEY": "hello"})
    await conn.start()
    frames = await conn.handle_input("env\r")
    data = " ".join(f["data"] for f in frames)
    assert "MY_KEY" in data


# ---------------------------------------------------------------------------
# stop — precise boolean (kills stop__mutmut_1: False → None)
# ---------------------------------------------------------------------------


async def test_stop_connected_is_exactly_false():
    conn = UshellConnector("s1")
    await conn.start()
    await conn.stop()
    assert conn.is_connected() is False


# ---------------------------------------------------------------------------
# get_analysis — structure and filter (kills get_analysis__mutmut_2,4,6)
# ---------------------------------------------------------------------------


async def test_get_analysis_line_structure():
    # Kills mutmut_2: "\n".join → "XX\nXX".join changes line prefixes
    conn = UshellConnector("s1")
    await conn.start()
    analysis = await conn.get_analysis()
    lines = analysis.split("\n")
    assert lines[0].startswith("[ushell analysis")
    assert lines[1].startswith("connected:")
    assert lines[2].startswith("current_line:")
    assert len(lines) == 3


# ---------------------------------------------------------------------------
# get_snapshot — cursor y, screen_hash, prompt_detected
# ---------------------------------------------------------------------------


async def test_get_snapshot_cursor_y_is_one():
    # Kills mutmut_14 ("XXyXX"), mutmut_15 ("Y"), mutmut_16 (y=2)
    conn = UshellConnector("s1")
    await conn.start()
    snap = await conn.get_snapshot()
    assert snap["cursor"]["y"] == 1


async def test_get_snapshot_screen_hash_matches_content():
    # Kills mutmut_25 (hash(None)→str(None)), mutmut_26 (hash(None))
    conn1 = UshellConnector("aaa-session")
    conn2 = UshellConnector("bbb-session")
    await conn1.start()
    await conn2.start()
    snap1 = await conn1.get_snapshot()
    snap2 = await conn2.get_snapshot()
    assert snap1["screen_hash"] != snap2["screen_hash"]


async def test_get_snapshot_screen_hash_derived_from_screen():
    # Kills mutmut_25,26,27 by verifying hash is computed from screen
    conn = UshellConnector("s1")
    await conn.start()
    snap = await conn.get_snapshot()
    screen = snap["screen"]
    assert snap["screen_hash"] == str(hash(screen))[:16]


async def test_get_snapshot_prompt_detected_structure():
    # Kills mutmut_36 ("XXprompt_idXX"), mutmut_37 ("PROMPT_ID"),
    # mutmut_38 ("XXushell_promptXX"), mutmut_39 ("USHELL_PROMPT")
    conn = UshellConnector("s1")
    await conn.start()
    snap = await conn.get_snapshot()
    assert snap["prompt_detected"]["prompt_id"] == "ushell_prompt"


# ---------------------------------------------------------------------------
# poll_messages — sleep duration (kills poll_messages__mutmut_11: 0.05 → 1.05)
# ---------------------------------------------------------------------------


async def test_poll_messages_sleep_duration():
    mock_sleep = AsyncMock()
    with patch("asyncio.sleep", mock_sleep):
        conn = UshellConnector("s1")
        await conn.start()
        await conn.poll_messages()  # first call: welcome frames, no sleep
        await conn.poll_messages()  # second call: should sleep(0.05)
    mock_sleep.assert_awaited_once_with(0.05)


# ---------------------------------------------------------------------------
# __init__ defaults — kills __init____mutmut_1 (session_id "XXXX"),
#                          __init____mutmut_2 (display_name "XXXX"),
#                          __init____mutmut_8 (_welcomed None)
# ---------------------------------------------------------------------------


def test_default_session_id_is_empty_string():
    conn = UshellConnector()
    assert conn._session_id == ""


def test_default_display_name_is_empty_string():
    conn = UshellConnector()
    assert conn._display_name == ""


def test_welcomed_starts_as_exactly_false():
    conn = UshellConnector("s1")
    assert conn._welcomed is False


# ---------------------------------------------------------------------------
# Animation: AnimatedResult dispatch → pending_frames → poll_messages
# ---------------------------------------------------------------------------


async def test_handle_input_animated_result():
    """AnimatedResult dispatch starts animation task + returns no frames."""

    conn = UshellConnector("s1")
    await conn.start()
    await conn.poll_messages()  # consume welcome

    # Patch dispatcher to return AnimatedResult
    anim = AnimatedResult(frames=["frame1\r\n", "frame2\r\n"], fps=100, loop=False)
    original_dispatch = conn._dispatcher.dispatch

    async def mock_dispatch(line: str) -> list[str] | AnimatedResult:
        if line == "testanim":
            return anim
        return await original_dispatch(line)

    conn._dispatcher.dispatch = mock_dispatch  # type: ignore[assignment]

    await conn.handle_input("testanim\r")
    # Animation runs in background
    assert conn._animation_task is not None

    # Wait for animation to finish (non-looping, 2 frames at 100fps). Await the
    # task itself instead of sleeping 0.2s past its expected ~20ms: a loaded
    # runner made `done()` a coin flip, and awaiting also surfaces an exception
    # the task raised rather than reporting it as "not finished".

    await asyncio.wait_for(conn._animation_task, timeout=10.0)
    assert conn._animation_task.done()

    # Pending frames should have animation output + prompt
    poll_result = await conn.poll_messages()
    assert len(poll_result) > 0
    all_data = " ".join(f["data"] for f in poll_result)
    assert "frame1" in all_data or "frame2" in all_data


async def test_stop_cancels_animation_task():
    """stop() cancels a running animation task."""

    conn = UshellConnector("s1")
    await conn.start()
    await conn.poll_messages()  # consume welcome

    # Start a looping animation — fps=1000 means ~1ms per frame,
    # so the loop=True branch (line 146→142) will execute within 50ms.
    anim = AnimatedResult(frames=["f1\r\n", "f2\r\n"], fps=1000, loop=True)

    async def mock_dispatch(line: str) -> list[str] | AnimatedResult:
        return anim

    conn._dispatcher.dispatch = mock_dispatch  # type: ignore[assignment]
    await conn.handle_input("anim\r")

    # Let it loop at least once (covers loop=True → continue)
    await asyncio.sleep(0.1)
    task = conn._animation_task
    assert task is not None
    assert not task.done()

    await conn.stop()
    await asyncio.wait({task}, timeout=10.0)
    assert task.cancelled()


async def test_handle_input_replaces_running_animation():
    """Second AnimatedResult cancels the first animation task."""

    conn = UshellConnector("s1")
    await conn.start()
    await conn.poll_messages()  # consume welcome

    anim1 = AnimatedResult(frames=["a\r\n"], fps=10, loop=True)
    anim2 = AnimatedResult(frames=["b\r\n"], fps=100, loop=False)
    call_count = 0

    async def mock_dispatch(line: str) -> list[str] | AnimatedResult:
        nonlocal call_count
        call_count += 1
        return anim1 if call_count == 1 else anim2

    conn._dispatcher.dispatch = mock_dispatch  # type: ignore[assignment]

    await conn.handle_input("first\r")

    await asyncio.sleep(0.05)
    task1 = conn._animation_task

    await conn.handle_input("second\r")
    await asyncio.sleep(0.05)
    assert task1 is not None
    assert task1.done() or task1.cancelled()


@pytest.mark.parametrize("loop", [True, False])
async def test_ctrl_c_ends_an_animation(loop: bool) -> None:
    """Nothing comes after the prompt that Ctrl+C gives back, not even what was drawn and not yet seen."""
    conn = UshellConnector("s1")
    await conn.start()
    await conn.poll_messages()  # consume welcome
    conn._dispatcher.dispatch = AsyncMock(  # type: ignore[method-assign]
        side_effect=[AnimatedResult(frames=["a"] * 1000, fps=1000, loop=loop), [PROMPT]]
    )
    await conn.handle_input("anim\r")
    task = conn._animation_task
    assert task is not None
    while len(conn._pending_frames) < 2:
        await asyncio.sleep(0.001)

    frames = await conn.handle_input("\x03")
    assert [frame["data"] for frame in frames] == ["^C\r\n", PROMPT]
    await asyncio.wait({task}, timeout=10.0)
    assert task.cancelled()
    assert await conn.poll_messages() == []
    assert (await conn.get_snapshot())["screen"] == PROMPT


async def test_an_animation_goes_on_while_somebody_types() -> None:
    conn = UshellConnector("s1")
    await conn.start()
    conn._dispatcher.dispatch = AsyncMock(  # type: ignore[method-assign]
        side_effect=[AnimatedResult(frames=["a"], fps=1000, loop=True), [PROMPT]]
    )
    await conn.handle_input("anim\r")
    task = conn._animation_task
    await conn.handle_input("help\r")
    assert conn._animation_task is task
    assert task is not None
    assert not task.done()
    await conn.stop()


async def test_poll_messages_returns_pending_frames():
    """Pending frames (e.g. from animation) are returned and cleared."""
    conn = UshellConnector("s1")
    await conn.start()
    await conn.poll_messages()  # consume welcome

    # Manually inject pending frames
    conn._pending_frames.append({"type": "term", "data": "test-pending"})
    frames = await conn.poll_messages()
    assert len(frames) == 1
    assert frames[0]["data"] == "test-pending"

    # Pending cleared
    frames2 = await conn.poll_messages()
    assert frames2 == []
