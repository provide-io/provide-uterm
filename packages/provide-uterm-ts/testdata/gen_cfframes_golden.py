#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-cloudflare
"""Generate the differential golden corpus for the frames a session accepts.

A WebSocket message is a stream of terminal text and control frames. What the
Durable Object does with it starts with ``parse_stream``: how large a message
and one input may be, which types there are, and which fields of each are kept.
A field that is not one of a type's is dropped, except for the frames that are
passed on whole.

A frame whose ``ts`` cannot be read as a number is left out of this corpus: the
reference lets the ``ValueError`` escape, and the port refuses the frame.

Usage (from the repository root)::

    uv run --package provide-uterm-cloudflare python \\
        packages/provide-uterm-ts/testdata/gen_cfframes_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any
from unittest.mock import patch

from provide.uterm.cloudflare.contracts import MessageLimits, ProtocolError, parse_stream

from provide.uterm.control_channel import encode_control_frame, encode_terminal_data

OUT = Path(__file__).with_name("cfframes_golden.json")

NOW = 1_700_000_000.5
TS = 12.25


def _control(*payloads: dict[str, Any]) -> str:
    """The payloads, framed one after the other."""
    return "".join(encode_control_frame(payload) for payload in payloads)


# One frame of each type, with what the type keeps and something it does not.
CONTROL_CASES: list[tuple[str, dict[str, Any]]] = [
    ("input", {"type": "input", "data": "ls\r", "ts": TS, "extra": 1}),
    ("input that is not text", {"type": "input", "data": 7, "ts": TS}),
    ("input that is null", {"type": "input", "data": None, "ts": TS}),
    ("input with nothing in it", {"type": "input", "ts": TS}),
    ("snapshot", {"type": "snapshot", "screen": "$ ", "ts": TS, "cursor": {"x": 1}}),
    (
        "snapshot with its cursor, size and prompt",
        {"type": "snapshot", "screen": "$ ", "ts": TS, "cursor": {"x": 2, "y": 0}, "cols": 80, "rows": 25}
        | {"prompt_detected": {"prompt_id": "shell"}, "screen_hash": "h"},
    ),
    (
        "snapshot with a size and prompt that are none",
        {"type": "snapshot", "screen": "$ ", "ts": TS, "cursor": [2, 0], "cols": "80", "rows": 0, "prompt_detected": 1},
    ),
    ("snapshot without a screen", {"type": "snapshot", "ts": TS}),
    ("snapshot whose screen is null", {"type": "snapshot", "screen": None, "ts": TS}),
    ("term", {"type": "term", "data": "out", "ts": TS}),
    ("control", {"type": "control", "action": "pause", "owner": "me", "ts": TS, "lease_s": 5}),
    ("control with no owner", {"type": "control", "action": "resume", "owner": None, "ts": TS}),
    ("analysis", {"type": "analysis", "formatted": "text", "raw": {}, "ts": TS}),
    ("hijack state", {"type": "hijack_state", "hijacked": True, "owner": "me", "lease_expires_at": 5, "ts": TS}),
    ("hijack state with nothing in it", {"type": "hijack_state", "ts": TS}),
    ("hijack state that is truthy", {"type": "hijack_state", "hijacked": "no", "owner": 3, "ts": TS}),
    ("worker hello", {"type": "worker_hello", "input_mode": "open", "ts": TS}),
    ("worker hello with a mode nobody knows", {"type": "worker_hello", "input_mode": "shared", "ts": TS}),
    (
        "worker hello with a range",
        {"type": "worker_hello", "protocol": {"min": 1, "max": 2, "preferred": 2, "other": 9}, "ts": TS},
    ),
    (
        "worker hello with a range in text",
        {"type": "worker_hello", "protocol": {"min": "1", "max": "two", "preferred": None}, "ts": TS},
    ),
    ("worker hello with an empty range", {"type": "worker_hello", "protocol": {"min": "x"}, "ts": TS}),
    ("worker hello with a range that is not one", {"type": "worker_hello", "protocol": [1, 2], "ts": TS}),
    ("worker hello with one version", {"type": "worker_hello", "protocol_version": "1", "ts": TS}),
    ("worker hello with a version nobody can read", {"type": "worker_hello", "protocol_version": "x", "ts": TS}),
    ("resume", {"type": "resume", "token": "t1", "ts": TS, "role": "admin"}),
    ("resume without a token", {"type": "resume", "ts": TS}),
    ("ack", {"type": "ack", "bytes": 4096, "ts": TS}),
    ("ack below zero", {"type": "ack", "bytes": -5, "ts": TS}),
    ("ack that is not a number", {"type": "ack", "bytes": "4096", "ts": TS}),
    ("ack that is not whole", {"type": "ack", "bytes": 1.5, "ts": TS}),
    ("ack without a count", {"type": "ack", "ts": TS}),
    *(
        (name, {"type": name, "ts": TS, "extra": 1})
        for name in (
            "snapshot_req",
            "error",
            "worker_connected",
            "worker_disconnected",
            "heartbeat",
            "ping",
            "hijack_request",
            "hijack_release",
            "hijack_step",
            "hello",
        )
    ),
    *(
        (name, {"type": name, "ts": TS, "extra": {"a": [1, None, "b"]}, "id": "r1"})
        for name in (
            "presence_update",
            "presence_sync",
            "presence_leave",
            "queued_input",
            "control_request",
            "http_action",
            "http_intercept_toggle",
            "http_inspect_toggle",
        )
    ),
    ("a time in text", {"type": "ping", "ts": "3.5"}),
    ("no time", {"type": "ping"}),
    ("a time that is no number", {"type": "ping", "ts": "yesterday"}),
    ("a time that is null", {"type": "ping", "ts": None}),
    ("a time that never comes", {"type": "ping", "ts": "inf"}),
    ("hijack state that ends at no time", {"type": "hijack_state", "lease_expires_at": "soon", "ts": TS}),
    ("no type", {"data": "x"}),
    ("a type that is not text", {"type": 7}),
    ("a type nobody knows", {"type": "launch"}),
    ("fan-out, which no session here serves", {"type": "fanout_send", "ts": TS}),
]

# (name, message, limits) — whole messages, and what is refused before a type is read.
STREAM_CASES: list[tuple[str, str, dict[str, int]]] = [
    ("text alone", "hello", {}),
    ("text with a DLE in it", encode_terminal_data("a\x10b"), {}),
    ("nothing", "", {}),
    ("text, a frame, and text again", "a" + _control({"type": "ping", "ts": TS}) + "b", {}),
    ("two frames", _control({"type": "ping", "ts": TS}, {"type": "resume", "token": "t", "ts": TS}), {}),
    ("a good frame and a bad one", _control({"type": "ping", "ts": TS}, {"type": "launch"}), {}),
    ("a frame that is cut off", _control({"type": "ping", "ts": TS})[:-1], {}),
    ("a frame that is not JSON", "\x10\x0200000002:{x", {}),
    ("a frame that is a list", "\x10\x0200000002:[]", {}),
    ("a DLE that begins nothing", "\x10x", {}),
    ("a message at the limit", "x" * 32, {"max_ws_message_bytes": 32}),
    ("a message over the limit", "x" * 33, {"max_ws_message_bytes": 32}),
    ("a message whose bytes are over the limit", "\u00e9" * 17, {"max_ws_message_bytes": 32}),
    ("input at the limit", "x" * 8, {"max_input_chars": 8}),
    ("input over the limit", "x" * 9, {"max_input_chars": 8}),
    ("input whose units are over the limit and characters are not", "\U0001f600" * 8, {"max_input_chars": 8}),
    ("input over the limit in a frame", _control({"type": "input", "data": "x" * 9}), {"max_input_chars": 8}),
]


def _parse(raw: str, frame_type: Any, limits: dict[str, int]) -> dict[str, Any]:
    """What the reference makes of a message."""
    with patch("provide.uterm.cloudflare.contracts.time.time", return_value=NOW):
        try:
            return {"frames": parse_stream(raw, data_frame_type=frame_type, limits=MessageLimits(**limits))}
        except ProtocolError as exc:
            return {"error": str(exc)}


def main() -> int:
    """Write the golden corpus and report what it covers."""
    corpus = {
        "now": NOW,
        "limits": {
            "max_ws_message_bytes": MessageLimits().max_ws_message_bytes,
            "max_input_chars": MessageLimits().max_input_chars,
        },
        "streams": [
            {"name": name, "raw": raw, "limits": {}, "browser": _parse(raw, "input", {})}
            for name, raw in ((name, _control(payload)) for name, payload in CONTROL_CASES)
        ]
        + [
            {
                "name": name,
                "raw": raw,
                "limits": limits,
                "browser": _parse(raw, "input", limits),
                "worker": _parse(raw, "term", limits),
            }
            for name, raw, limits in STREAM_CASES
        ],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(CONTROL_CASES)} frames, {len(STREAM_CASES)} messages)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
