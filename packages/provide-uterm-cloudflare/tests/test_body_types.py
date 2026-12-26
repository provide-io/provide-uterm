#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A body of the wrong type is answered with a 4xx, and nothing of it is stored."""

from __future__ import annotations

import json
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock

import pytest
from provide.uterm.cloudflare.api._pam import handle_pam_event
from provide.uterm.cloudflare.api._profiles import route_profiles
from provide.uterm.cloudflare.api._tunnel_api import handle_tunnels
from provide.uterm.cloudflare.config import CloudflareConfig
from provide.uterm.cloudflare.entry.handlers import _handle_connect

NOT_AN_OBJECT = "request body must be a JSON object"
WRONG_BODIES = [None, 5, True, "text", [], [{"name": "x"}]]
WRONG_STRINGS = [5, True, ["x"], {"x": "y"}]
WRONG_TAGS = [5, True, "abc", {"a": 1}, ["a", 5], [None]]
PROFILE = {"profile_id": "p1", "owner": "alice", "name": "kept", "connector_type": "ssh", "visibility": "private"}


def _request(body: Any) -> Any:
    return SimpleNamespace(method="POST", headers={}, json=AsyncMock(return_value=body))


def _kv() -> Any:
    return AsyncMock(get=AsyncMock(return_value=json.dumps(PROFILE)))


async def _answer(route: str, body: Any, kv: Any) -> Any:
    env = SimpleNamespace(SESSION_REGISTRY=kv)
    request = _request(body)
    if route == "connect":
        return await _handle_connect(request, env, CloudflareConfig())
    if route == "pam":
        return await handle_pam_event(request, env)
    if route == "tunnels":
        return await handle_tunnels(request, env)
    path, method = {"create": ("/api/profiles", "POST"), "update": ("/api/profiles/p1", "PUT")}[route]
    return await route_profiles(request, env, path, method, "alice", is_admin=True)


async def _refused(route: str, body: Any, problem: str) -> None:
    kv = _kv()
    response = await _answer(route, body, kv)
    assert response.status == 422
    assert json.loads(response.body) == {"detail" if route in ("create", "update") else "error": problem}
    kv.put.assert_not_awaited()


@pytest.mark.parametrize("body", WRONG_BODIES, ids=repr)
@pytest.mark.parametrize("route", ["connect", "pam", "tunnels", "create", "update"])
async def test_a_body_that_is_no_object_is_refused(route: str, body: Any) -> None:
    await _refused(route, body, NOT_AN_OBJECT)


STRINGS = {
    "connect": ["connector_type", "display_name", "input_mode"],
    "pam": ["event", "username", "tty", "mode"],
    "create": ["connector_type", "name", "host", "username", "input_mode", "visibility"],
    "update": ["name", "host", "username", "input_mode", "visibility"],
}


@pytest.mark.parametrize("value", WRONG_STRINGS, ids=repr)
@pytest.mark.parametrize(("route", "field"), [(route, field) for route, fields in STRINGS.items() for field in fields])
async def test_a_field_that_is_no_string_is_refused(route: str, field: str, value: Any) -> None:
    await _refused(route, {"event": "open", "username": "alice", field: value}, f"{field} must be a string")


@pytest.mark.parametrize("tags", WRONG_TAGS, ids=repr)
@pytest.mark.parametrize("route", ["connect", "tunnels", "create", "update"])
async def test_tags_that_are_no_strings_are_refused(route: str, tags: Any) -> None:
    await _refused(route, {"tags": tags}, "tags must be a list of strings")


@pytest.mark.parametrize("route", ["create", "update"])
async def test_a_profile_has_a_port_and_a_flag(route: str) -> None:
    for port in ("22", True, 22.5, -1, 65536, [22]):
        await _refused(route, {"port": port}, "port must be a port number")
    for flag in ("yes", 1, []):
        await _refused(route, {"recording_enabled": flag}, "recording_enabled must be true or false")
    for port in (0, 65535):
        assert json.loads((await _answer(route, {"port": port}, _kv())).body)["port"] == port


@pytest.mark.parametrize("route", ["connect", "create", "update"])
async def test_a_null_field_is_as_good_as_none(route: str) -> None:
    fields = [*STRINGS[route], "tags", "port", "recording_enabled"]
    response = await _answer(route, dict.fromkeys(fields), _kv())
    assert response.status == 200


async def test_a_body_that_is_converted_is_judged_after_that() -> None:
    kv = _kv()
    proxy = SimpleNamespace(to_py=lambda: {"display_name": "box", "tags": ["a"]})
    entry = json.loads((await _answer("connect", proxy, kv)).body)
    assert (entry["display_name"], entry["tags"], entry["connector_type"]) == ("box", ["a"], "shell")
