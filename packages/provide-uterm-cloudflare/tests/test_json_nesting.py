#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How deep JSON from outside nests is counted before a parser sees it.

One that is too deep gets the answer of malformed JSON.
"""

from __future__ import annotations

import base64
import json
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import Edge, Fleet, Registry, Text, bearer, signed_in
from provide.uterm.cloudflare._json_nesting import MAX_FRAME_NESTING, MAX_NESTING, loads, nests_deeper
from provide.uterm.cloudflare.auth import jwt as worker_jwt
from provide.uterm.cloudflare.contracts import ProtocolError, parse_stream

SOURCES = Path(__file__).parents[1] / "src"
_parse = json.loads


def _nested(levels: int) -> str:
    """An object of so many levels."""
    return '{"a":' * levels + "1" + "}" * levels


@pytest.fixture
def _no_parser_sees_it(monkeypatch: pytest.MonkeyPatch) -> None:
    def parse(text: str | bytes, **options: Any) -> Any:
        read = text if isinstance(text, str) else text.decode()
        assert read.count("{") + read.count("[") <= MAX_NESTING, "parsed before its nesting was checked"
        return _parse(text, **options)

    monkeypatch.setattr(json, "loads", parse)
    monkeypatch.setattr("provide.uterm.control_channel._json_loads", parse)


@pytest.mark.parametrize(
    ("text", "levels", "deeper"),
    [
        ("1", 0, False),
        ("[]", 0, True),
        (_nested(32), 32, False),
        (_nested(33), 32, True),
        (_nested(64), 64, False),
        (_nested(65), 64, True),
        ("[" * 5000, 64, True),
        ("[]" * 5000, 64, False),
        ("[" + "[{}]," * 100 + "1]", 3, False),
        ('["' + "[" * 100 + '"]', 1, False),
        (r'["\"' + "[" * 100 + '"]', 1, False),
        (r'["\\",' + "[" * 100, 64, True),
        ('["' + "[" * 100, 1, False),
        ("\\" + "x" + "[" * 100, 64, True),
    ],
)
def test_levels_are_counted_outside_of_strings(text: str, levels: int, deeper: bool) -> None:
    assert nests_deeper(text, levels) is deeper


def test_one_that_is_too_deep_is_malformed() -> None:
    assert loads(_nested(MAX_NESTING)) == _parse(_nested(MAX_NESTING))
    for text in (
        _nested(MAX_NESTING + 1),
        _nested(MAX_NESTING + 1).encode(),
        _nested(MAX_NESTING + 1).encode("utf-16"),
    ):
        with pytest.raises(json.JSONDecodeError, match="nests deeper than 64 levels"):
            loads(text)


def test_nothing_else_parses_in_the_worker() -> None:
    """But for the role map, which is the operator's."""
    named = {
        path.relative_to(SOURCES).name
        for path in SOURCES.rglob("*.py")
        for line in path.read_text(encoding="utf-8").splitlines()
        if "json.loads(" in line or "await request.json(" in line
    }
    assert named == {"_json_nesting.py", "config.py"}


@pytest.mark.usefixtures("_no_parser_sees_it")
class TestDoors:
    @pytest.mark.parametrize("levels", [MAX_NESTING + 1, 5000])
    @pytest.mark.parametrize("part", [0, 1, 2])
    @pytest.mark.parametrize("in_worker", [True, False])
    async def test_a_token(self, levels: int, part: int, in_worker: bool, monkeypatch: pytest.MonkeyPatch) -> None:
        monkeypatch.setattr(worker_jwt, "_IN_CF_RUNTIME", in_worker)
        deep = base64.urlsafe_b64encode(_nested(levels).encode()).rstrip(b"=").decode()
        parts = signed_in()["Authorization"].removeprefix("Bearer ").split(".")
        # The last one has a dot within its claims.
        parts[1 if part == 2 else part] = f"{deep[:8]}.{deep[8:]}" if part == 2 else deep
        token = bearer(".".join(parts))
        assert (await Edge("s1").ask("/api/sessions/s1", headers=token))[0] == 401
        assert (await Fleet().ask("/api/sessions", token)).status == 401

    @pytest.mark.parametrize(
        ("path", "method"),
        [
            ("/api/connect", "POST"),
            ("/api/tunnels", "POST"),
            ("/api/sessions", "DELETE"),
            ("/api/profiles", "POST"),
            ("/api/pam-events", "POST"),
        ],
    )
    async def test_a_body_that_the_worker_reads(self, path: str, method: str) -> None:
        fleet = Fleet()
        deep = await fleet.ask(path, signed_in(), method, body=Text(_nested(5000)))
        malformed = await fleet.ask(path, signed_in(), method, body=Text("{"))
        assert (deep.status, _shape(deep.body)) == (malformed.status, _shape(malformed.body))

    @pytest.mark.parametrize(
        "path", ["/worker/s1/input_mode", "/worker/s1/hijack/acquire", "/api/sessions/s1/webhooks"]
    )
    async def test_a_body_that_the_object_reads(self, path: str) -> None:
        answers = []
        for text in (_nested(5000), "{"):
            edge = Edge(registry=Registry({"s1": {"visibility": "public", "owner": "someone"}}))
            await edge.worker()
            answers.append(await edge.ask(path, method="POST", body=Text(text), headers=signed_in()))
        assert answers[0][0] == answers[1][0]

    @pytest.mark.parametrize("who", ["worker", "browser"])
    async def test_a_control_frame(self, who: str) -> None:
        edge = Edge()
        worker, browser = await edge.worker(), await edge.browser()
        sender = worker if who == "worker" else browser
        await edge.runtime.webSocketMessage(sender, _frame(_nested(5000)))
        browser.take()
        await edge.say(browser, {"type": "ping"})
        assert [frame["type"] for frame in browser.take()] == ["heartbeat"]

    @pytest.mark.parametrize("channel", [0, 3])
    async def test_a_tunnel_frame(self, channel: int) -> None:
        edge = Edge()
        worker, browser = await edge.worker(), await edge.browser()
        browser.take()
        await edge.runtime.webSocketMessage(worker, bytes([channel, 0]) + _nested(5000).encode())
        assert browser.take() == []

    async def test_what_the_registry_holds(self) -> None:
        fleet = Fleet()
        fleet.registry.data |= {"session:s1": _nested(5000), "profile:p1": _nested(5000)}
        fleet.registry.say("s2", session_id="s2", visibility="public", owner="alice")
        listed = _parse((await fleet.ask("/api/sessions", signed_in())).body)
        assert [session["session_id"] for session in listed] == ["s2"]
        assert _parse((await fleet.ask("/api/profiles", signed_in())).body) == []


@pytest.mark.usefixtures("_no_parser_sees_it")
class TestWhatTheObjectPutAway:
    """Read back by another runtime, which goes on without what it cannot read."""

    @staticmethod
    async def _edge() -> Edge:
        """A session with a row in every table, each with JSON that nests deep."""
        edge = Edge(registry=Registry({"s1": {"visibility": "public", "owner": "someone"}}))
        worker = await edge.worker()
        await edge.say(worker, {"type": "snapshot", "screen": "one"})
        hook = {"url": "https://hooks.example/one", "event_types": ["snapshot"]}
        assert (await edge.ask("/api/sessions/s1/webhooks", method="POST", body=hook, headers=signed_in()))[0] == 200
        edge.runtime.store.save_tunnel_invite_state("s1", {"_credentials_at": 1.0})
        for table, column in (
            ("session_state", "last_snapshot_json"),
            ("session_events", "payload_json"),
            ("session_meta", "tags_json"),
            ("tunnel_invite_state", "entry_json"),
            ("webhooks", "event_types_json"),
        ):
            changed = edge.database.execute(f"UPDATE {table} SET {column} = ?", (_nested(5000),))  # noqa: S608
            assert changed.rowcount > 0, table
        return edge

    async def test_a_row(self) -> None:
        edge = await self._edge()
        edge.wake()
        for path in ("", "/snapshot", "/events", "/recording/entries"):
            assert (await edge.ask(f"/api/sessions/s1{path}", headers=signed_in()))[0] == 200, path
        fleet = Fleet()
        fleet.registry, fleet.objects["s1"] = edge.registry, edge
        download = await fleet.ask("/api/sessions/s1/recording/download", signed_in())
        assert [_parse(line)["data"] for line in download.body.text().splitlines()][:1] == [{}]
        # Nobody can say which events it is for.
        hooks = (await edge.ask("/api/sessions/s1/webhooks", headers=signed_in()))[1]["webhooks"]
        assert [hook["event_types"] for hook in hooks] == [[]]
        worker, browser = await edge.worker(), await edge.browser()
        browser.take()
        await edge.say(worker, {"type": "snapshot", "screen": "two"})
        assert [frame["screen"] for frame in browser.take() if frame["type"] == "snapshot"] == ["two"]

    async def test_a_socket_s_attachment(self) -> None:
        edge = Edge()
        browser, other = await edge.browser(), await edge.browser()
        browser.attachment = "uterm-v2:" + _nested(5000)
        edge.wake()
        await edge.say(browser, {"type": "ping"})
        other.take()
        await edge.say(other, {"type": "ping"})
        assert [frame["type"] for frame in other.take()] == ["heartbeat"]


def _shape(body: str) -> object:
    """An answer without what is new in each."""
    answer = _parse(body)
    return sorted(answer) if {"session_id", "tunnel_id", "profile_id"} & answer.keys() else answer


def _frame(payload: str) -> str:
    return f"\x10\x02{len(payload.encode()):08x}:{payload}"


@pytest.mark.parametrize(("levels", "refused"), [(MAX_FRAME_NESTING, False), (MAX_FRAME_NESTING + 1, True)])
def test_a_control_frame_nests_as_deep_as_on_the_hosted_server(levels: int, refused: bool) -> None:
    text = '{"type":"http_action","a":' + _nested(levels - 1) + "}"
    if not refused:
        assert parse_stream(_frame(text), data_frame_type="input")[0]["type"] == "http_action"
        return
    with pytest.raises(ProtocolError, match="^control payload nests deeper than 32$"):
        parse_stream(_frame(text), data_frame_type="input")


async def test_a_key_set(monkeypatch: pytest.MonkeyPatch, _no_parser_sees_it: None) -> None:
    async def answer(*_args: object) -> bytes:
        return _nested(5000).encode()

    monkeypatch.setattr(worker_jwt, "_read_with_js", answer)
    with pytest.raises(json.JSONDecodeError):
        await worker_jwt._request_jwks("https://idp.example/jwks")
