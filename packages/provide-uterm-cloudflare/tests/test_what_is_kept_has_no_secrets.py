#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What is kept of a session's output, and told to webhooks, has no secrets in it.

It is redacted and cut as the hosted server does it: replays ``default`` of the
corpus ``stream_redaction``, ``tunnel_data`` of the corpus ``workerframes``, and the
corpus ``cfkept`` of what a Worker keeps of a long text.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import time
from pathlib import Path
from typing import Any

import pytest
from cf_session_doubles import WORKER_BEARER, Edge, bearer, request, signed_in
from provide.uterm.cloudflare.do import _webhooks
from provide.uterm.cloudflare.state._kept_output import kept_of

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.bridge.models import WorkerTermState

_CORPORA = Path(__file__).parents[2] / "provide-uterm-ts" / "testdata"
REDACTION = json.loads((_CORPORA / "stream_redaction_golden.json").read_text(encoding="utf-8"))
FRAMES = json.loads((_CORPORA / "workerframes_golden.json").read_text(encoding="utf-8"))

LONG = json.loads((_CORPORA / "cfkept_golden.json").read_text(encoding="utf-8"))

KEY = "AKIA" + "ABCDEFGH" * 2
HIDDEN = "[AWS_ACCESS_KEY_REDACTED]"
LONGEST = TerminalDefaults.MAX_EVENT_DATA_CHARS


@pytest.fixture
async def edge() -> Edge:
    return Edge()


def _kept(edge: Edge, kind: str) -> list[dict[str, Any]]:
    events = edge.runtime.store.list_events_since("s1", 0, limit=100)
    return [event["data"] for event in events if event["type"] == kind]


async def _hosted(kind: str, frame: dict[str, Any]) -> dict[str, Any]:
    """What the hosted server keeps of the same."""
    hub = TermHub()
    hub.registry.setdefault("s1", WorkerTermState())
    event = await hub.append_event("s1", kind, frame)
    return dict(event["data"])


@pytest.mark.parametrize("row", REDACTION["default"], ids=lambda row: row["input"][:24])
async def test_what_a_worker_prints_is_kept_without_secrets(row: dict[str, str], edge: Edge) -> None:
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": row["input"]})
    assert [frame["data"] for frame in _kept(edge, "term")] == [row["output"]]


def _is_text(data: str) -> bool:
    try:
        bytes.fromhex(data).decode()
    except UnicodeDecodeError:
        return False
    return True


_WHOLE = [row for row in FRAMES["tunnel_data"] if all(_is_text(frame["hex"]) for frame in row["frames"])]


@pytest.mark.parametrize("row", _WHOLE, ids=lambda row: row["name"])
async def test_what_a_tunnel_shows_is_kept_as_a_workers_output(row: dict[str, Any], edge: Edge) -> None:
    agent = await edge.join("/tunnel/s1", bearer(WORKER_BEARER))
    for frame in row["frames"]:
        head = bytes([frame["channel"], frame["flags"]])
        await edge.runtime.webSocketMessage(agent, head + bytes.fromhex(frame["hex"]))
    if row["ends"]:
        await edge.runtime.webSocketClose(agent, 1000, "", True)
    # The corpus was made by a hub that keeps fewer characters of an event.
    assert "".join(frame["data"][: FRAMES["event_chars"]] for frame in _kept(edge, "term")) == row["kept"]


@pytest.mark.parametrize(
    ("kind", "content"),
    [
        ("term", {"data": f"id {KEY}!"}),
        ("term", {"data": "x" * LONGEST}),
        ("term", {"data": "x" * (LONGEST + 1)}),
        ("term", {"data": "\N{GRINNING FACE}" * (LONGEST + 1)}),
        ("term", {"data": "x" * (LONGEST - 6) + " " + KEY + " and more"}),
        ("term", {"data": f"{KEY} " * 400}),
        ("snapshot", {"screen": f"id {KEY}", "raw_tail": f"tail {KEY}", "cols": 80, "rows": 25}),
        ("snapshot", {"screen": "x" * (LONGEST + 1) + " " + KEY, "raw_tail": None, "prompt_detected": None}),
        (
            "snapshot",
            {"screen": "", "prompt_detected": {"prompt_id": "p", "match": [f"is it {KEY}?"], "is_idle": True}},
        ),
        ("analysis", {"formatted": f"it says {KEY}", "raw": f"raw {KEY}"}),
        ("analysis", {"formatted": "", "raw": {"rows": [f"{KEY}", 5, None]}}),
        ("http_req", {"id": "r1", "url": f"/?key={KEY}"}),
        ("worker_connected", {"worker_id": "s1"}),
    ],
)
async def test_what_is_kept_is_what_the_hosted_server_keeps(kind: str, content: dict[str, Any], edge: Edge) -> None:
    frame = {"type": kind, **content}
    before = json.dumps(frame)
    await edge.runtime.broadcast_worker_frame(frame)
    assert _kept(edge, kind) == [{"type": kind, **await _hosted(kind, content)}]
    # The one who sent it has it as it was, and so has whoever watches now.
    assert json.dumps(frame) == before


async def test_what_is_no_text_is_kept_as_it_is_but_for_the_text_in_it(edge: Edge) -> None:
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": 42})
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": {"deep": [KEY]}})
    await edge.runtime.broadcast_worker_frame({"type": "term"})
    assert _kept(edge, "term") == [
        {"type": "term", "data": 42},
        {"type": "term", "data": {"deep": [HIDDEN]}},
        {"type": "term"},
    ]


@pytest.mark.parametrize("row", LONG["rows"], ids=lambda row: row["name"])
def test_what_is_kept_of_a_long_text(row: dict[str, Any]) -> None:
    kept = kept_of("term", {"data": "".join(text * times for text, times in row["input"])})["data"]
    assert (len(kept), kept[-40:]) == (row["chars"], row["end"])
    assert hashlib.sha256(kept.encode()).hexdigest() == row["sha256"]


# A secret is in two pieces there.
_SECRETS = ["".join(text for text, _ in row["input"][2:4]) for row in LONG["rows"] if "cut off" in row["name"]]


@pytest.mark.parametrize("between", [",", "|", " ", "\n", ";"])
@pytest.mark.parametrize("secret", sorted({text[1:-1] for text in _SECRETS}), ids=lambda secret: secret[:12])
def test_no_piece_of_a_secret_is_kept_wherever_it_is_cut_off(secret: str, between: str) -> None:
    short = f"eyJ{'p' * 32}.eyJ{'q' * 32}.{'r' * 36}{between}"
    # What says that a secret comes may stay: its name, or the first line of a key.
    value = secret.partition("\n")[2] or secret.partition("=")[2] or secret
    for there in range(1, len(secret) + 2):
        left = LONG["looked_through"] - there - 1
        lead = short * (left // len(short) - 1)
        text = lead + "-" * (left - len(lead)) + between + secret + between + "and so on" * 99
        kept = kept_of("term", {"data": text})["data"]
        # The marker is of what was before it, so all of this is within what may be kept.
        assert "[JWT_REDACTED]" in kept
        assert len(kept) < LONG["kept"]
        assert value[:6] not in kept, there


async def test_what_is_cut_off_is_not_looked_through(edge: Edge) -> None:
    """Text that is not kept costs nothing, however much there is of it."""
    before = time.process_time()
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": "eyJ-" * 250_000})
    assert time.process_time() - before < 5
    assert [len(frame["data"]) for frame in _kept(edge, "term")] == [LONGEST]


async def test_half_a_secret_is_not_kept_either(edge: Edge) -> None:
    """What was looked at may end in one, and all before it may have become short."""
    token = f"eyJ{'a' * 997}.eyJ{'b' * 997}.{'c' * 1000}"
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": f"{token} " * 40})
    (kept,) = _kept(edge, "term")
    assert set(kept["data"].split()) == {"[JWT_REDACTED]"}


@pytest.mark.parametrize("kind", ["", "OPENSSH "])
def test_a_part_of_a_key_is_not_kept_after_many_whole_ones(kind: str) -> None:
    line = "b3BlbnNzaC1rZXktdjEAAAAA"
    key = "\n".join([f"-----BEGIN {kind}PRIVATE KEY-----", *[line] * 20, f"-----END {kind}PRIVATE KEY-----"])
    # Wherever in a key that ends which is looked through.
    for before in range(len(key) + 1):
        kept = kept_of("term", {"data": "." * before + f"\n{key}" * 60})["data"]
        assert line not in kept, before
        assert kept.count("[PRIVATE_KEY_REDACTED]") > 20


async def test_what_comes_after_a_key_is_kept(edge: Edge) -> None:
    key = "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"  # pragma: allowlist secret
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": f"{key}\n" + "word " * 9000})
    (kept,) = _kept(edge, "term")
    assert kept["data"] == ("[PRIVATE_KEY_REDACTED]\n" + "word " * 9000)[:LONGEST]


async def test_who_watches_has_the_screen_as_it_is(edge: Edge) -> None:
    socket = await edge.browser()
    socket.take()
    text = f"id {KEY} " + "x" * LONGEST
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": text})
    await edge.runtime.broadcast_worker_frame({"type": "snapshot", "screen": KEY, "cols": 80, "rows": 25})
    assert [frame.get("data") or frame.get("screen") for frame in socket.take()] == [text, KEY]


async def test_a_webhook_hears_what_is_kept(edge: Edge, monkeypatch: pytest.MonkeyPatch) -> None:
    told: list[dict[str, Any]] = []

    async def deliver(_url: str, payload: dict[str, Any], _secret: str | None, *, _fetch: Any = None) -> None:
        told.append(payload["event"])

    monkeypatch.setattr(_webhooks, "_deliver_webhook", deliver)
    hook = {"url": "https://hooks.example.test/", "pattern": "REDACTED"}
    assert (await edge.ask("/api/sessions/s1/webhooks", method="POST", body=hook, headers=signed_in()))[0] == 200
    for frame in (
        {"type": "term", "data": f"{KEY} " + "x" * LONGEST},
        {"type": "snapshot", "screen": KEY},
        {"type": "snapshot", "screen": "nothing"},
    ):
        await edge.runtime.broadcast_worker_frame(frame)
    await asyncio.gather(*edge.runtime._webhook_tasks)
    assert [event["data"].get("data") or event["data"]["screen"] for event in told] == [
        f"{HIDDEN} " + "x" * (LONGEST - len(HIDDEN) - 1),
        HIDDEN,
    ]


@pytest.mark.parametrize("path", ["events/watch", "events/stream", "recording/entries", "recording/download"])
async def test_nobody_reads_it_later(path: str, edge: Edge) -> None:
    await edge.runtime.broadcast_worker_frame({"type": "term", "data": KEY})
    await edge.runtime.broadcast_worker_frame({"type": "snapshot", "screen": KEY})
    answer: Any = await edge.runtime.fetch(request(f"/api/sessions/s1/{path}", headers=signed_in()))
    said = answer.body if isinstance(answer.body, str) else answer.body.text()
    assert (answer.status, said.count(HIDDEN), KEY in said) == (200, 2, False)
