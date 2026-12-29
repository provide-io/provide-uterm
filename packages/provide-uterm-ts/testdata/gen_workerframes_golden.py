#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-server
"""Generate the differential golden corpus for the frames of a worker that nobody can read.

Each row is one frame that a worker sends and what comes of it: whether the
worker is still connected (`closed` is the code it is told otherwise), and what
a viewer is sent. After every frame the worker sends the terminal data
`still here`, which the viewer gets unless the worker was closed.

**One bad frame ends nothing.** A frame that cannot be made into one for the
viewers is dropped: neither the worker nor its viewers may go down with it.
That includes a frame a viewer could not be sent, such as half of a character
written as an escape (`"\\ud800"`), which is legal JSON and no UTF-8.

**A number is a finite one.** A time that is text for infinity or for no number
is a time like any other that cannot be read: the hub's own takes its place.

**A payload that is no control JSON at all is another matter**: the stream it
stands in is not to be trusted, and is closed with 1003. `1e999` is one of
those (`control_channel` § `reject`).

`worker` has frames of a worker's control channel, `tunnel_http` payloads of a
tunnel's HTTP channel (a JSON object each, which goes to the viewers with
`_channel` added; one that names a type must name one that begins with `http`, for
the others are the hub's own to say) and `tunnel_control` those of its control channel. The input mode of either's hello is
told to the viewers, as any other change of it is. The hub's
clock stands at `now`.

`tunnel_data` has the frames of one tunnel, each its channel, its flags (1 ends the
channel) and its bytes in hexadecimal, and `shown`: all the terminal output that a
viewer is sent, however it is cut. The bytes are UTF-8, and a character may begin in one frame
and end in the next one of its channel: what is unfinished waits. It is given out
as a replacement character when the channel ends, or, if the row says `ends`, the
connection, before the viewer is told that the worker is gone.
It is the session's output like that of any other worker, so it is among its events too, as
events of the type `term`: `kept` is what those hold in `data`, in their order. What is
secret is replaced there, and one event holds at most `event_chars` characters, however many
bytes or halves of a pair those are.

`activity` is what keeps a session from being disconnected for its silence, once nobody
watches it: whether a frame of a `worker` or a `tunnel` `counts`, or that it `connects`,
which has no payload. A worker's payload is what it sends, a tunnel's a frame in hexadecimal.

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_workerframes_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import TYPE_CHECKING, Any
from unittest.mock import patch

from fastapi import APIRouter, FastAPI
from fastapi.testclient import TestClient
from provide.uterm.client import connect_test_ws
from starlette.websockets import WebSocketDisconnect

from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.tunnel.fastapi_routes import register_tunnel_routes
from provide.uterm.tunnel.protocol import CHANNEL_CONTROL, CHANNEL_DATA, CHANNEL_HTTP, encode_frame

if TYPE_CHECKING:
    from collections.abc import Callable

OUT = Path(__file__).with_name("workerframes_golden.json")

NOW = 1000.0
STILL_HERE = "still here"
HUGE = "9" * 400
#: The least a hub can be told to keep of one event.
EVENT_CHARS = 256
#: What an AWS access key looks like. This is none.
SECRET = "AKIA" + "ABCDEFGH" * 2

# (name, payload) — the JSON text of one frame.
WORKER: list[tuple[str, str]] = [
    ("a snapshot", '{"type":"snapshot","screen":"a","cols":100,"rows":30,"ts":5}'),
    ("a size that is infinite", '{"type":"snapshot","cols":1e999}'),
    ("a size that is text for infinity", '{"type":"snapshot","cols":"Infinity","rows":"1e999"}'),
    ("a size that is no size", '{"type":"snapshot","cols":-1,"rows":[]}'),
    ("a cursor that is none", '{"type":"snapshot","cursor":{"x":"abc","y":0}}'),
    ("a time beyond a double", f'{{"type":"snapshot","ts":{HUGE}}}'),
    ("a time that is text for infinity", '{"type":"snapshot","ts":"Infinity"}'),
    ("a time that is text for no number", '{"type":"analysis","formatted":"a","ts":"nan"}'),
    ("a time that is text beyond a double", '{"type":"analysis","formatted":"a","ts":"1e999"}'),
    ("half a character on the screen", '{"type":"snapshot","screen":"\\ud800"}'),
    ("half a character in an analysis", '{"type":"analysis","formatted":"\\udfff"}'),
    ("half a character deep in an analysis", '{"type":"analysis","formatted":"a","raw":{"a":["\\ud800"]}}'),
    ("half a character in a status", '{"type":"status","state":"\\ud800"}'),
    ("half a character as a key of a status", '{"type":"status","\\ud800":1}'),
    ("two halves that are one character", '{"type":"status","state":"\\ud83d\\ude00","ts":5}'),
    ("a type that is a list", '{"type":["snapshot"]}'),
    ("a type that is an object", '{"type":{"a":1}}'),
    ("no type", "{}"),
    ("a hello with a mode that is a list", '{"type":"worker_hello","input_mode":["open"]}'),
]

TUNNEL_HTTP: list[tuple[str, str]] = [
    ("a request", '{"type":"http_req","id":"r1"}'),
    ("no type", '{"id":"r1"}'),
    ("a list", "[]"),
    ("a text", '"x"'),
    ("null", "null"),
    ("no JSON", "{"),
    ("a type that is a list", '{"type":["http_req"]}'),
    ("a type that is null", '{"type":null}'),
    ("a state of the hub's", '{"type":"hijack_state","hijacked":true,"owner":"me","input_mode":"hijack"}'),
    ("the end of the worker", '{"type":"worker_disconnected","worker_id":"w1"}'),
    ("output of the terminal", '{"type":"term","data":"forged"}'),
    ("an approval", '{"type":"approval_resolved","request_id":"r1","approved":true}'),
    ("a type of another case", '{"type":"HTTP_req"}'),
    ("an empty type", '{"type":""}'),
    ("a type that nobody has yet", '{"type":"http_trailer"}'),
    ("a number that is none", '{"type":"http_req","ms":NaN}'),
    ("an infinite number, deep inside", '{"type":"http_req","a":[{"ms":1e999}]}'),
    ("half a character", '{"type":"http_req","url":"\\ud800"}'),
    ("as deep as a viewer reads", '{"type":"http_req","a":' + "[" * 31 + "]" * 31 + "}"),
    ("deeper than a viewer reads", '{"type":"http_req","a":' + "[" * 32 + "]" * 32 + "}"),
    ("deeper than anybody reads", "[" * 100_000),
]

TUNNEL_CONTROL: list[tuple[str, str]] = [
    ("a snapshot", '{"type":"snapshot","screen":"a","cols":100,"rows":30,"ts":5}'),
    ("a time beyond a double", f'{{"type":"snapshot","ts":{HUGE}}}'),
    ("half a character on the screen", '{"type":"snapshot","screen":"\\ud800"}'),
    ("a size that is no size", '{"type":"resize","cols":"x","rows":[]}'),
    ("a channel that is none", '{"type":"close","channel":"x"}'),
    ("a mode that opens the terminal", '{"type":"open","input_mode":"open"}'),
    ("a mode that is the one it was", '{"type":"open","input_mode":"hijack"}'),
    ("no mode, which opens it too", '{"type":"open"}'),
    ("a mode that is none", '{"type":"open","input_mode":"closed"}'),
    ("a mode that is a list", '{"type":"open","input_mode":["open"]}'),
    ("a type that is a list", '{"type":["snapshot"]}'),
    ("no object", "[1]"),
]


def _in_text(payload: str) -> str:
    """A payload as a frame of the control channel."""
    return f"\x10\x02{len(payload.encode()):08x}:{payload}"


#: Its number does not matter: every channel but those of the control and of HTTP is terminal output.
OTHER_CHANNEL = 2
_DATA, _END = 0, 1
_CHARACTERS = {"two": "\u00e9", "three": "\u20ac", "four": "\U0001f600"}


def _frames(*pieces: bytes) -> list[tuple[int, int, bytes]]:
    return [(CHANNEL_DATA, _DATA, piece) for piece in pieces]


# (name, whether the connection ends then, the frames)
TUNNEL_DATA: list[tuple[str, bool, list[tuple[int, int, bytes]]]] = [
    ("whole characters", False, _frames("a\u00e9\u20ac\U0001f600".encode())),
    *(
        (f"a character of {size} bytes, split after {at}", False, _frames(b"a" + raw[:at], raw[at:] + b"b"))
        for size, raw in ((size, text.encode()) for size, text in _CHARACTERS.items())
        for at in range(1, len(raw))
    ),
    ("one byte a frame", False, _frames(*(bytes([byte]) for byte in "\u20ac\U0001f600".encode()))),
    ("a byte that begins nothing", False, _frames(b"a\xffb", b"\x80")),
    ("a character that goes on with another letter", False, _frames(b"a\xe2\x82", b"b")),
    ("a character that begins anew", False, _frames(b"\xe2\x82", "\u20ac".encode())),
    ("half a surrogate pair", False, _frames(b"\xed\xa0", b"\x80")),
    ("an overlong form", False, _frames(b"\xc0", b"\xaf")),
    ("beyond the last character", False, _frames(b"\xf4\x90", b"\x80\x80")),
    ("an empty frame in between", False, _frames(b"\xe2", b"", b"\x82\xac")),
    (
        "each channel for itself",
        False,
        [
            (CHANNEL_DATA, _DATA, b"\xe2\x82"),
            (OTHER_CHANNEL, _DATA, b"\xc3"),
            (CHANNEL_DATA, _DATA, b"\xac"),
            (OTHER_CHANNEL, _DATA, b"\xa9"),
        ],
    ),
    ("the channel ends in a character", False, [*_frames(b"a\xe2\x82"), (CHANNEL_DATA, _END, b"")]),
    ("the channel ends between two", False, [*_frames(b"a"), (CHANNEL_DATA, _END, b"")]),
    (
        "nothing is left of it when the channel goes on",
        False,
        [*_frames(b"\xe2\x82"), (CHANNEL_DATA, _END, b""), *_frames(b"\xac")],
    ),
    ("another channel ends", False, [*_frames(b"\xe2\x82"), (OTHER_CHANNEL, _END, b""), *_frames(b"\xac")]),
    ("the connection ends in a character", True, _frames(b"a\xf0\x9f\x98")),
    ("the connection ends between two", True, _frames(b"a")),
    ("a key", False, _frames(f"id {SECRET}!".encode())),
    ("as much as an event keeps", False, _frames(("\U0001f600" * EVENT_CHARS).encode())),
    ("more than an event keeps", False, _frames(("\u00e9" * EVENT_CHARS + "b").encode(), b"c")),
    ("a key where an event is cut off", False, _frames(("-" * (EVENT_CHARS - 10) + SECRET).encode())),
    (
        "the connection ends in one of each channel",
        True,
        [(CHANNEL_DATA, _DATA, b"\xe2"), (OTHER_CHANNEL, _DATA, b"\xc3")],
    ),
]


#: (door, name, what is sent or nothing for that it connects)
ACTIVITY: list[tuple[str, str, str | bytes | None]] = [
    ("worker", "it connects", None),
    ("worker", "output", "a"),
    ("worker", "a screen", _in_text('{"type":"snapshot","screen":"a"}')),
    ("tunnel", "it connects", None),
    ("tunnel", "output", encode_frame(CHANNEL_DATA, b"a")),
    ("tunnel", "output of another channel", encode_frame(OTHER_CHANNEL, b"a")),
    ("tunnel", "a request", encode_frame(CHANNEL_HTTP, b'{"type":"http_req","id":"r1"}')),
    ("tunnel", "a request that nobody can be sent", encode_frame(CHANNEL_HTTP, b"[]")),
    ("tunnel", "a screen", encode_frame(CHANNEL_CONTROL, b'{"type":"snapshot","screen":"a"}')),
    ("tunnel", "the size of the terminal", encode_frame(CHANNEL_CONTROL, b'{"type":"resize","cols":80,"rows":25}')),
]


def _server() -> tuple[TermHub, FastAPI]:
    hub = TermHub(
        resolve_browser_role=lambda _ws, _id: "operator",
        allow_workers_without_token=True,
        max_event_data_chars=EVENT_CHARS,
    )
    app = FastAPI()
    app.include_router(hub.create_router(extra_route_registrars=[register_tunnel_routes]))
    return hub, app


def _activity_row(door: str, name: str, sent: str | bytes | None) -> dict[str, Any]:
    hub, app = _server()
    path = "/ws/worker/w1/term" if door == "worker" else "/tunnel/w1"
    with TestClient(app) as client, connect_test_ws(client, "/ws/browser/w1/term") as viewer:
        while viewer.receive_json()["type"] != "hijack_state":
            pass
        state = hub.registry.require("w1")
        state.last_activity_at = 0.0
        with client.websocket_connect(path) as worker:
            while viewer.receive_json()["type"] != "worker_connected":
                pass
            if sent is not None:
                state.last_activity_at = 0.0
                # What comes behind it is told to the viewer, and is no activity.
                if isinstance(sent, bytes):
                    worker.send_bytes(sent)
                    worker.send_bytes(encode_frame(CHANNEL_CONTROL, b'{"type":"open","input_mode":"open"}'))
                else:
                    worker.send_text(sent)
                    worker.send_text(_in_text('{"type":"worker_hello","input_mode":"open"}'))
                while viewer.receive_json()["type"] != "hijack_state":
                    pass
            counts = state.last_activity_at > 0.0
    shown = sent.hex() if isinstance(sent, bytes) else sent
    return {"door": door, "name": name, "sent": shown, "counts": counts}


def _data_row(name: str, ends: bool, frames: list[tuple[int, int, bytes]]) -> dict[str, Any]:
    hub, app = _server()
    shown = ""
    with TestClient(app) as client, client.websocket_connect("/tunnel/w1") as agent:
        with connect_test_ws(client, "/ws/browser/w1/term") as viewer:
            while viewer.receive_json()["type"] != "hijack_state":
                pass
            for channel, flags, payload in frames:
                agent.send_bytes(encode_frame(channel, payload, flags=flags))
            if ends:
                agent.close()
            else:
                agent.send_bytes(encode_frame(CHANNEL_CONTROL, b'{"type":"open","input_mode":"open"}'))
            # The next thing a viewer is told that is no output.
            while (frame := viewer.receive_json())["type"] == "term":
                shown += frame["data"]
            events = hub.registry.require("w1").events
            kept = [event["data"]["data"] for event in events if event["type"] == "term"]
    return {
        "name": name,
        "ends": ends,
        "frames": [{"channel": channel, "flags": flags, "hex": payload.hex()} for channel, flags, payload in frames],
        "shown": shown,
        "kept": "".join(kept),
    }


def _row(name: str, payload: str, path: str, send: Callable[[Any, str], None], more: Callable[[Any], None]) -> Any:
    hub = TermHub(resolve_browser_role=lambda _ws, _id: "operator", allow_workers_without_token=True)
    tunnel = APIRouter()
    register_tunnel_routes(hub, tunnel)
    app = FastAPI()
    app.include_router(hub.create_router())
    app.include_router(tunnel)

    seen: list[dict[str, Any]] = []
    closed: int | None = None
    with TestClient(app) as client, client.websocket_connect(path) as worker:
        with connect_test_ws(client, "/ws/browser/w1/term") as viewer:
            while viewer.receive_json()["type"] != "hijack_state":
                pass
            send(worker, payload)
            more(worker)
            while True:
                frame = viewer.receive_json()
                if frame.get("type") == "worker_disconnected" or frame.get("data") == STILL_HERE:
                    break
                seen.append(frame)
        if frame.get("type") == "worker_disconnected":
            try:
                while True:
                    message = worker.receive()
                    if message["type"] == "websocket.close":
                        closed = message["code"]
                        break
            except WebSocketDisconnect as exc:
                closed = exc.code
    return {"name": name, "payload": payload, "closed": closed, "viewer": seen}


def _worker(name: str, payload: str) -> Any:
    return _row(
        name,
        payload,
        "/ws/worker/w1/term",
        lambda worker, text: worker.send_text(_in_text(text)),
        lambda worker: worker.send_text(STILL_HERE),
    )


def _tunnel(channel: int) -> Callable[[str, str], Any]:
    return lambda name, payload: _row(
        name,
        payload,
        "/tunnel/w1",
        lambda worker, text: worker.send_bytes(encode_frame(channel, text.encode())),
        lambda worker: worker.send_bytes(encode_frame(CHANNEL_DATA, STILL_HERE.encode())),
    )


def _build() -> dict[str, Any]:
    """What comes of every frame."""
    with patch("time.time", return_value=NOW):
        return {
            "now": NOW,
            "still_here": STILL_HERE,
            "worker": [_worker(*case) for case in WORKER],
            "tunnel_http": [_tunnel(CHANNEL_HTTP)(*case) for case in TUNNEL_HTTP],
            "tunnel_control": [_tunnel(CHANNEL_CONTROL)(*case) for case in TUNNEL_CONTROL],
            "tunnel_data": [_data_row(*case) for case in TUNNEL_DATA],
            "event_chars": EVENT_CHARS,
            "activity": [_activity_row(*case) for case in ACTIVITY],
        }


def main() -> int:
    """Write the golden corpus and report what it covers."""
    corpus = _build()
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
    print(
        f"wrote {OUT} ({len(WORKER) + len(TUNNEL_HTTP) + len(TUNNEL_CONTROL) + len(TUNNEL_DATA) + len(ACTIVITY)} rows)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
