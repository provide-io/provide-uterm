#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The text of a tunnel's channels, whose bytes its agent cuts into frames anywhere.

As on the hosted server: the bytes of a character that is not whole yet wait for
the next frame of their channel, and what is no UTF-8 becomes a replacement
character. The object may sleep in between, so they wait on the agent's socket.
"""

from __future__ import annotations

import codecs
import json
import time
from typing import TYPE_CHECKING

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from provide.uterm.cloudflare.cf_types import CFWebSocket
    from provide.uterm.cloudflare.contracts import RuntimeProtocol

_new_decoder = codecs.getincrementaldecoder("utf-8")
#: Under which name a socket has the beginnings of characters: pairs of the
#: channel and the bytes in hexadecimal. Both Workers write it so.
_UNFINISHED = "unfinished"
#: On how many channels a character may be incomplete at a time. What is attached to a socket has to be short.
_UNFINISHED_CHANNELS = 16
#: How much of what a tunnel printed stands for its screen.
_SCREEN_CHARS = 32768


def _unfinished(runtime: RuntimeProtocol, ws: CFWebSocket) -> dict[int, str]:
    return dict(loads(runtime._attachment_data(ws).get(_UNFINISHED) or "[]"))


def _note(runtime: RuntimeProtocol, ws: CFWebSocket, unfinished: dict[int, str]) -> None:
    said = json.dumps(list(unfinished.items()), separators=(",", ":")) if unfinished else None
    runtime._attach_note(ws, _UNFINISHED, said)


def text_of(runtime: RuntimeProtocol, ws: CFWebSocket, channel: int, payload: bytes) -> str:
    """The text of what came on *channel*, up to the last character that is whole."""
    unfinished = _unfinished(runtime, ws)
    before = unfinished.pop(channel, "")
    decoder = _new_decoder("replace")
    text = decoder.decode(bytes.fromhex(before) + payload)
    rest = decoder.getstate()[0].hex()
    if rest and len(unfinished) >= _UNFINISHED_CHANNELS:
        return text + decoder.decode(b"", final=True)
    if rest != before:
        _note(runtime, ws, {**unfinished, channel: rest} if rest else unfinished)
    return text


def end_of_channel(runtime: RuntimeProtocol, ws: CFWebSocket, channel: int) -> str:
    """What is left of *channel*, which begins anew if it goes on."""
    unfinished = _unfinished(runtime, ws)
    if channel not in unfinished:
        return ""
    del unfinished[channel]
    _note(runtime, ws, unfinished)
    return "\N{REPLACEMENT CHARACTER}"


def end_of_all(runtime: RuntimeProtocol, ws: CFWebSocket) -> str:
    """What is left of all channels of an agent that is gone."""
    return "\N{REPLACEMENT CHARACTER}" * len(_unfinished(runtime, ws))


async def show(runtime: RuntimeProtocol, text: str, *, final: bool = False) -> None:
    """Show what a tunnel's terminal printed, and keep the end of it as its screen."""
    if not text:
        return
    screen = str((runtime.last_snapshot or {}).get("screen", "")) + text
    if not final:
        runtime.last_snapshot = {"type": "snapshot", "screen": screen[-_SCREEN_CHARS:], "ts": time.time()}
    await runtime.broadcast_worker_frame({"type": "term", "data": text, "ts": time.time()})
