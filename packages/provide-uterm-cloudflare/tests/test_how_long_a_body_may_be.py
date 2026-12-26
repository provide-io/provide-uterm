#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A body that is too long is refused, and not taken for one that says nothing."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import Edge, Fleet, Registry, Text, request, signed_in
from provide.uterm.cloudflare.api._body import MAX_BODY_BYTES, BodyTooLongError, read_text

GOLDEN = Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "jsonnesting_golden.json"
TOO_LONG = "request body too large"


def _of_length(nbytes: int, **fields: Any) -> Text:
    """An object with *fields* that is so many bytes long."""
    text = json.dumps({**fields, "more": ""})
    return Text(text[:-2] + "x" * (nbytes - len(text)) + '"}')


def test_it_is_as_long_as_on_the_hosted_server() -> None:
    assert json.loads(GOLDEN.read_text("utf-8"))["max_body_bytes"] == MAX_BODY_BYTES


async def test_no_more_of_it_is_read_than_it_may_be_long() -> None:
    asked = request("/", method="POST", body=Text("é" * MAX_BODY_BYTES))
    with pytest.raises(BodyTooLongError):
        await read_text(asked)
    # The rest is not waited for. Whether a length was given does not matter.
    assert MAX_BODY_BYTES < asked.body.read_bytes <= MAX_BODY_BYTES + 65_536
    assert asked.body.cancelled


async def test_a_character_may_come_in_two_parts() -> None:
    text = "x" + "é" * 65_536
    assert await read_text(request("/", method="POST", body=Text(text))) == text
    assert await read_text(request("/")) == ""


@pytest.mark.parametrize(
    ("path", "method", "said"),
    [
        ("/api/connect", "POST", "error"),
        ("/api/tunnels", "POST", "error"),
        ("/api/sessions", "DELETE", "error"),
        ("/api/pam-events", "POST", "error"),
        ("/api/profiles", "POST", "detail"),
        ("/api/profiles/p1", "PUT", "detail"),
        ("/api/profiles/p1/connect", "POST", "detail"),
    ],
)
async def test_what_the_worker_reads(path: str, method: str, said: str) -> None:
    fleet = Fleet()
    fleet.registry.data["profile:p1"] = json.dumps({"profile_id": "p1", "owner": "someone", "connector_type": "ssh"})
    before = dict(fleet.registry.data)
    answer = await fleet.ask(path, signed_in(), method, body=_of_length(MAX_BODY_BYTES + 1))
    assert (answer.status, json.loads(answer.body)) == (413, {said: TOO_LONG})
    assert fleet.registry.data == before
    assert (await fleet.ask(path, signed_in(), method, body=_of_length(MAX_BODY_BYTES))).status != 413


@pytest.mark.parametrize(
    ("path", "method"),
    [
        ("/worker/s1/hijack/acquire", "POST"),
        ("/worker/s1/hijack/6d2f8a34-0a3c-4c55-9b0c-3f1f3a2c7e11/heartbeat", "POST"),
        ("/worker/s1/hijack/6d2f8a34-0a3c-4c55-9b0c-3f1f3a2c7e11/send", "POST"),
        ("/worker/s1/input_mode", "POST"),
        ("/api/sessions/s1/mode", "POST"),
        ("/api/sessions/s1", "PATCH"),
        ("/api/sessions/s1/annotate", "POST"),
        ("/api/sessions/s1/webhooks", "POST"),
    ],
)
async def test_what_the_object_reads(path: str, method: str) -> None:
    edge = Edge(registry=Registry({"s1": {"visibility": "public", "owner": "someone"}}))
    worker = await edge.worker()
    worker.take()
    answer = await edge.ask(path, method=method, body=_of_length(MAX_BODY_BYTES + 1), headers=signed_in())
    assert answer == (413, {"error": TOO_LONG})
    assert worker.take() == []
    status, _ = await edge.ask(path, method=method, body=_of_length(MAX_BODY_BYTES), headers=signed_in())
    assert status != 413


async def test_who_asks_comes_first() -> None:
    edge = Edge(registry=Registry({"s1": {"visibility": "public", "owner": "someone"}}))
    status, _ = await edge.ask(
        "/worker/s1/hijack/acquire",
        method="POST",
        body=_of_length(MAX_BODY_BYTES + 1),
        headers=signed_in("viewer", "another"),
    )
    assert status == 403
