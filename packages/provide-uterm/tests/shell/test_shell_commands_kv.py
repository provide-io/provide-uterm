#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for provide.uterm.shell._commands — CommandDispatcher KV commands."""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock

import pytest

from provide.uterm.shell.commands import CommandDispatcher


def make_dispatcher(ctx: dict[str, Any] | None = None) -> CommandDispatcher:
    return CommandDispatcher(ctx or {})


def first_data(frames: list[str]) -> str:
    return frames[0]


def make_kv_ctx(kv: Any) -> dict:
    env = SimpleNamespace(SESSION_REGISTRY=kv)
    return {"env": env}


# ---------------------------------------------------------------------------
# kv command
# ---------------------------------------------------------------------------


async def test_cmd_kv_no_env():
    d = make_dispatcher()
    frames = await d.dispatch("kv list")
    assert "not available" in first_data(frames)


async def test_cmd_kv_env_without_session_registry():
    env = SimpleNamespace()  # no SESSION_REGISTRY attr
    d = make_dispatcher({"env": env})
    frames = await d.dispatch("kv list")
    assert "not available" in first_data(frames)


async def test_cmd_kv_list_with_keys_as_dicts():
    kv = AsyncMock()
    result = MagicMock()
    result.keys = [{"name": "session:abc"}, {"name": "session:def"}]
    kv.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv list")
    data = first_data(frames)
    assert "session:abc" in data


async def test_cmd_kv_list_with_keys_as_objects():
    kv = AsyncMock()
    result = MagicMock()
    key_obj = SimpleNamespace(name="session:xyz")
    result.keys = [key_obj]
    kv.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv list")
    assert "session:xyz" in first_data(frames)


async def test_cmd_kv_list_keys_as_plain_strings():
    kv = AsyncMock()
    result = MagicMock()
    # Object without .name — falls back to str(k)
    result.keys = ["session:plain"]
    # hasattr(result, 'keys') is True (it's an attribute)
    kv.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv list")
    assert "session:plain" in first_data(frames)


async def test_cmd_kv_list_empty():
    kv = AsyncMock()
    result = MagicMock()
    result.keys = []
    kv.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv list")
    assert "no keys" in first_data(frames)


async def test_cmd_kv_list_exception():
    kv = AsyncMock()
    kv.list = AsyncMock(side_effect=Exception("list error"))
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv list")
    assert "list error" in first_data(frames)


async def test_cmd_kv_list_result_as_dict():
    # result without .keys attr — falls back to result.get("keys", [])
    # Use a MagicMock that returns False for hasattr(..., "keys")
    kv = AsyncMock()
    result = MagicMock(spec=[])  # spec=[] means no attributes, so hasattr(result, "keys") is False
    result.get = MagicMock(return_value=[{"name": "session:dictkey"}])
    kv.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv list")
    assert "session:dictkey" in first_data(frames)


async def test_cmd_kv_get_no_key():
    kv = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv get")
    assert "usage: kv get" in first_data(frames)


async def test_cmd_kv_get_with_prefix():
    kv = AsyncMock()
    kv.get = AsyncMock(return_value="some_value")
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv get session:mykey")
    data = first_data(frames)
    assert "some_value" in data
    assert "session:mykey" in data


async def test_cmd_kv_get_without_prefix():
    kv = AsyncMock()
    kv.get = AsyncMock(return_value="val")
    d = make_dispatcher(make_kv_ctx(kv))
    await d.dispatch("kv get mykey")
    # should prepend session:
    kv.get.assert_called_once_with("session:mykey")


async def test_cmd_kv_get_missing_key():
    kv = AsyncMock()
    kv.get = AsyncMock(return_value=None)
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv get missing")
    assert "key not found" in first_data(frames)


async def _shown(value: str) -> str:
    """What ``kv get`` shows of what is stored."""
    kv = AsyncMock()
    kv.get = AsyncMock(return_value=value)
    [said] = await make_dispatcher(make_kv_ctx(kv)).dispatch("kv get s1")
    return said.split("\r\n")[1]


async def test_cmd_kv_get_leaves_out_what_a_tunnel_is_opened_with():
    """What a shell shows is recorded, and an entry holds what lets somebody into its tunnel."""
    secrets = [f"{who}_{what}" for who in ("worker", "share", "control") for what in ("token", "token_hash")]
    secrets += [f"{who}_invite_{what}" for who in ("share", "control") for what in ("token", "hash")]
    entry = {"session_id": "s1"} | dict.fromkeys(secrets, "not to be seen") | {"share_token_expires_at": 1.5}
    assert await _shown(json.dumps(entry)) == '{"session_id":"s1","share_token_expires_at":1.5}'


@pytest.mark.parametrize("value", ["two  words", "[1, 2]", "null", '"share_token"', "{", "{" * 5000])
async def test_cmd_kv_get_shows_what_is_no_entry_as_it_is(value: str):
    assert await _shown(value) == value


async def test_cmd_kv_get_shows_text_that_can_be_sent():
    """A name may have half of a pair of surrogates in it, which no text that goes out can."""
    assert (
        await _shown('{"display_name": "\\u00e9 \\ud83d\\ude00 \\ud83d"}')
        == '{"display_name":"\u00e9 \U0001f600 \\ud83d"}'
    )


class _JsNull:
    """What a Worker's registry gives for a key that is not there: no ``None``, and only falsy."""

    def __bool__(self) -> bool:
        return False


async def test_cmd_kv_get_of_a_key_that_is_not_there_at_the_edge():
    kv = AsyncMock()
    kv.get = AsyncMock(return_value=_JsNull())
    [said] = await make_dispatcher(make_kv_ctx(kv)).dispatch("kv get s1")
    assert "key not found: session:s1" in said


async def test_cmd_kv_get_exception():
    kv = AsyncMock()
    kv.get = AsyncMock(side_effect=Exception("get error"))
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv get mykey")
    assert "get error" in first_data(frames)


async def test_cmd_kv_invalid_subcommand():
    kv = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv foo")
    assert "usage: kv list" in first_data(frames)


async def test_cmd_kv_no_subcommand():
    kv = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv")
    assert "usage: kv list" in first_data(frames)


# ---------------------------------------------------------------------------
# kv set tests
# ---------------------------------------------------------------------------


async def test_cmd_kv_set_no_args():
    kv = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv set")
    assert "usage: kv set" in first_data(frames)


async def test_cmd_kv_set_missing_value():
    kv = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv set mykey")
    assert "usage: kv set" in first_data(frames)


async def test_cmd_kv_set_success():
    kv = AsyncMock()
    kv.put = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv set mykey value")
    kv.put.assert_called_once_with("session:mykey", "value")
    assert "set" in first_data(frames)


async def test_cmd_kv_set_with_prefix():
    kv = AsyncMock()
    kv.put = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv set session:mykey value")
    kv.put.assert_called_once_with("session:mykey", "value")
    assert "set" in first_data(frames)


async def test_cmd_kv_set_exception():
    kv = AsyncMock()
    kv.put = AsyncMock(side_effect=Exception("put error"))
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv set mykey value")
    assert "put error" in first_data(frames)


# ---------------------------------------------------------------------------
# kv delete tests
# ---------------------------------------------------------------------------


async def test_cmd_kv_delete_no_arg():
    kv = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv delete")
    assert "usage: kv delete" in first_data(frames)


async def test_cmd_kv_delete_success():
    kv = AsyncMock()
    kv.delete = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv delete mykey")
    kv.delete.assert_called_once_with("session:mykey")
    assert "deleted" in first_data(frames)


async def test_cmd_kv_delete_with_prefix():
    kv = AsyncMock()
    kv.delete = AsyncMock()
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv delete session:mykey")
    kv.delete.assert_called_once_with("session:mykey")
    assert "deleted" in first_data(frames)


async def test_cmd_kv_delete_exception():
    kv = AsyncMock()
    kv.delete = AsyncMock(side_effect=Exception("delete error"))
    d = make_dispatcher(make_kv_ctx(kv))
    frames = await d.dispatch("kv delete mykey")
    assert "delete error" in first_data(frames)


OBEYED = "\x1b]0;x\x07\t\r\n\x7f\x9b2J"
SHOWN = "\ufffd]0;x\ufffd\ufffd\ufffd\ufffd\ufffd\ufffd2J"


async def _said(line: str, ctx: dict[str, Any]) -> str:
    [said] = await make_dispatcher(ctx).dispatch(line)
    return said


async def test_what_others_wrote_does_not_steer_the_terminal():
    """A name or a value is somebody's text, and whoever looks at it is an admin."""
    kv, storage = AsyncMock(), AsyncMock()
    kv.list.return_value = storage.list.return_value = SimpleNamespace(keys=[{"name": OBEYED}])
    kv.get.return_value = storage.get.return_value = OBEYED
    row = {"session_id": OBEYED, "lifecycle_state": OBEYED, "connector_type": OBEYED}
    ctx = make_kv_ctx(kv) | {"storage": storage, "list_kv_sessions": AsyncMock(return_value=[row])}
    for line, times in (("kv list", 1), ("kv get s1", 1), ("storage list", 1), ("storage get x", 1), ("sessions", 3)):
        said = await _said(line, ctx)
        assert said.count(SHOWN) == times, line
        assert not {"\x07", "\t", "\x7f", "\x9b", "\x1b]"} & {said[i : i + n] for i in range(len(said)) for n in (1, 2)}
