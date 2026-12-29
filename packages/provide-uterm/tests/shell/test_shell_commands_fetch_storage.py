#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Tests for provide.uterm.shell._commands — CommandDispatcher fetch and storage commands."""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, MagicMock

from provide.uterm.shell.commands import CommandDispatcher


def make_dispatcher(ctx: dict[str, Any] | None = None) -> CommandDispatcher:
    return CommandDispatcher(ctx or {})


def first_data(frames: list[str]) -> str:
    return frames[0]


def make_storage_ctx(storage: Any) -> dict:
    return {"storage": storage}


# ---------------------------------------------------------------------------
# fetch command
# ---------------------------------------------------------------------------


async def test_cmd_fetch_no_url():
    d = make_dispatcher()
    frames = await d.dispatch("fetch")
    assert "usage: fetch" in first_data(frames)


# ---------------------------------------------------------------------------
# fetch -X POST tests
# ---------------------------------------------------------------------------


async def test_cmd_fetch_minus_x_no_method():
    d = make_dispatcher()
    frames = await d.dispatch("fetch -X")
    assert "usage: fetch" in first_data(frames)


async def test_cmd_fetch_minus_x_no_url():
    d = make_dispatcher()
    frames = await d.dispatch("fetch -X POST")
    assert "usage: fetch" in first_data(frames)


# ---------------------------------------------------------------------------
# storage tests
# ---------------------------------------------------------------------------


async def test_cmd_storage_no_storage():
    d = make_dispatcher()
    frames = await d.dispatch("storage list")
    assert "not available" in first_data(frames)


async def test_cmd_storage_list_with_keys():
    storage = AsyncMock()
    result = MagicMock()
    result.keys = [{"name": "key1"}, {"name": "key2"}]
    storage.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage list")
    data = first_data(frames)
    assert "key1" in data
    assert "key2" in data


async def test_cmd_storage_list_empty():
    storage = AsyncMock()
    result = MagicMock()
    result.keys = []
    storage.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage list")
    assert "no storage keys found" in first_data(frames)


async def test_cmd_storage_list_exception():
    storage = AsyncMock()
    storage.list = AsyncMock(side_effect=Exception("storage error"))
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage list")
    assert "storage error" in first_data(frames)


async def test_cmd_storage_get_no_key():
    storage = AsyncMock()
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage get")
    assert "usage: storage get" in first_data(frames)


async def test_cmd_storage_get_success():
    storage = AsyncMock()
    storage.get = AsyncMock(return_value="myvalue")
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage get mykey")
    data = first_data(frames)
    assert "myvalue" in data
    assert "mykey" in data


async def test_cmd_storage_get_not_found():
    storage = AsyncMock()
    storage.get = AsyncMock(return_value=None)
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage get mykey")
    assert "key not found" in first_data(frames)


async def test_cmd_storage_get_exception():
    storage = AsyncMock()
    storage.get = AsyncMock(side_effect=Exception("get error"))
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage get mykey")
    assert "get error" in first_data(frames)


async def test_cmd_storage_invalid_subcommand():
    storage = AsyncMock()
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage bogus")
    assert "usage: storage list" in first_data(frames)


async def test_cmd_storage_list_keys_as_objects():
    storage = AsyncMock()
    result = MagicMock()
    key_obj = SimpleNamespace(name="obj_key")
    result.keys = [key_obj]
    storage.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage list")
    assert "obj_key" in first_data(frames)


async def test_cmd_storage_list_keys_as_plain_strings():
    storage = AsyncMock()
    result = MagicMock()
    result.keys = ["plain_key"]
    storage.list = AsyncMock(return_value=result)
    d = make_dispatcher(make_storage_ctx(storage))
    frames = await d.dispatch("storage list")
    assert "plain_key" in first_data(frames)
