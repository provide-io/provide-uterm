#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for provide.uterm.shell._commands — CommandDispatcher."""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

import pytest

from provide.uterm.shell._output import PROMPT, error_msg, success_msg
from provide.uterm.shell.commands import CommandDispatcher


def make_dispatcher(ctx: dict[str, Any] | None = None) -> CommandDispatcher:
    return CommandDispatcher(ctx or {})


def first_data(frames: list[str]) -> str:
    return frames[0]


# ---------------------------------------------------------------------------
# dispatch — basic routing
# ---------------------------------------------------------------------------


async def test_dispatch_empty_line():
    d = make_dispatcher()
    frames = await d.dispatch("")
    assert frames[0].endswith(" ")  # PROMPT ends with space


async def test_dispatch_ctrl_c():
    d = make_dispatcher()
    frames = await d.dispatch("\x03")
    assert len(frames) == 1


async def test_dispatch_exit():
    d = make_dispatcher()
    frames = await d.dispatch("exit")
    assert "Goodbye" in first_data(frames)


async def test_dispatch_quit():
    d = make_dispatcher()
    frames = await d.dispatch("quit")
    assert "Goodbye" in first_data(frames)


async def test_dispatch_ctrl_d():
    d = make_dispatcher()
    frames = await d.dispatch("\x04")
    assert "Goodbye" in first_data(frames)


async def test_dispatch_help():
    d = make_dispatcher()
    frames = await d.dispatch("help")
    assert "ushell commands" in first_data(frames)


async def test_dispatch_clear():
    d = make_dispatcher()
    frames = await d.dispatch("clear")
    # clear screen escape
    assert "\x1b[2J" in first_data(frames)


async def test_dispatch_unknown_command():
    d = make_dispatcher()
    frames = await d.dispatch("bogus")
    assert "unknown command" in first_data(frames)


async def test_dispatch_case_insensitive():
    d = make_dispatcher()
    frames = await d.dispatch("HELP")
    assert "ushell commands" in first_data(frames)


async def test_dispatch_strips_whitespace():
    d = make_dispatcher()
    frames = await d.dispatch("  help  ")
    assert "ushell commands" in first_data(frames)


# ---------------------------------------------------------------------------
# No command evaluates code
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("line", ["py", "py 2+2", "PY print(1)", "python 2+2", "eval 2+2", "exec x = 1"])
async def test_no_command_evaluates_code(line):
    data = first_data(await make_dispatcher().dispatch(line))
    assert f"unknown command: {line.split()[0].lower()!r}" in data


# ---------------------------------------------------------------------------
# sessions command
# ---------------------------------------------------------------------------


async def test_cmd_sessions_no_list_fn():
    d = make_dispatcher()
    frames = await d.dispatch("sessions")
    assert "not available" in first_data(frames)


async def test_cmd_sessions_empty():
    async def list_fn():
        return []

    d = make_dispatcher({"list_kv_sessions": list_fn})
    frames = await d.dispatch("sessions")
    assert "no sessions" in first_data(frames)


async def test_cmd_sessions_with_data():
    async def list_fn():
        return [
            {"session_id": "s1", "lifecycle_state": "running", "connector_type": "shell", "connected": True},
            {"session_id": "s2", "lifecycle_state": "idle", "connector_type": "telnet", "connected": False},
        ]

    d = make_dispatcher({"list_kv_sessions": list_fn})
    frames = await d.dispatch("sessions")
    data = first_data(frames)
    assert "s1" in data
    assert "live" in data
    assert "idle" in data


async def test_cmd_sessions_exception():
    async def list_fn():
        raise RuntimeError("kv error")

    d = make_dispatcher({"list_kv_sessions": list_fn})
    frames = await d.dispatch("sessions")
    assert "kv error" in first_data(frames)


async def test_cmd_sessions_missing_fields():
    async def list_fn():
        return [{}]  # all fields missing → defaults to "?"

    d = make_dispatcher({"list_kv_sessions": list_fn})
    frames = await d.dispatch("sessions")
    assert "?" in first_data(frames)


# ---------------------------------------------------------------------------
# env command
# ---------------------------------------------------------------------------


async def test_cmd_env_no_env():
    d = make_dispatcher({"my_key": "val"})
    frames = await d.dispatch("env")
    assert "my_key" in first_data(frames)


async def test_cmd_env_with_env_object():
    env = SimpleNamespace(SESSION_REGISTRY=object(), _private="hidden")
    d = make_dispatcher({"env": env})
    frames = await d.dispatch("env")
    data = first_data(frames)
    assert "SESSION_REGISTRY" in data
    assert "_private" not in data


async def test_cmd_env_empty_ctx():
    d = make_dispatcher({})
    frames = await d.dispatch("env")
    assert "(empty context)" in first_data(frames)


async def test_cmd_env_with_env_no_public_attrs():
    # env object with only private attrs → shows context heading with no lines → empty context? No:
    # lines would be empty → output = info_msg("(empty context)")
    class _EmptyEnv:
        _x = 1

    d = make_dispatcher({"env": _EmptyEnv()})
    frames = await d.dispatch("env")
    # lines is empty → "(empty context)"
    assert "(empty context)" in first_data(frames)


# ---------------------------------------------------------------------------
# help <cmd> tests
# ---------------------------------------------------------------------------


async def test_help_cmd_kv():
    d = make_dispatcher()
    frames = await d.dispatch("help kv")
    assert "kv" in first_data(frames)
    assert "usage" not in first_data(frames).lower() or "kv list" in first_data(frames)


async def test_help_does_not_know_py():
    d = make_dispatcher()
    assert "no help for 'py'" in first_data(await d.dispatch("help py"))
    assert "py <expr>" not in first_data(await d.dispatch("help"))


async def test_help_cmd_bogus():
    d = make_dispatcher()
    frames = await d.dispatch("help bogus")
    assert "no help for" in first_data(frames)


# ---------------------------------------------------------------------------
# sessions kill tests
# ---------------------------------------------------------------------------


async def _kill(line: str, end_session: object = None) -> str:
    [said] = await make_dispatcher({"end_session": end_session} if end_session else {}).dispatch(line)
    return said


@pytest.mark.parametrize("line", ["sessions kill", "sessions kill  ", "sessions kill a/b", "sessions kill two words"])
async def test_cmd_sessions_kill_needs_the_name_of_a_session(line: str):
    end = AsyncMock()
    assert await _kill(line, end) == error_msg("usage: sessions kill <session_id>") + PROMPT
    end.assert_not_called()


async def test_cmd_sessions_kill_where_nobody_can():
    assert await _kill("sessions kill sid1") == error_msg("SESSION_RUNTIME DO binding not available") + PROMPT


@pytest.mark.parametrize(
    ("there_was", "says"), [(True, success_msg("ended sid1")), (False, error_msg("session not found: sid1"))]
)
async def test_cmd_sessions_kill_says_what_became_of_the_session(there_was: bool, says: str):
    end = AsyncMock(return_value=there_was)
    assert await _kill("sessions kill sid1", end) == says + PROMPT
    end.assert_awaited_once_with("sid1")


async def test_cmd_sessions_kill_says_what_went_wrong():
    assert await _kill("sessions kill sid1", AsyncMock(side_effect=RuntimeError("no"))) == error_msg("no") + PROMPT
