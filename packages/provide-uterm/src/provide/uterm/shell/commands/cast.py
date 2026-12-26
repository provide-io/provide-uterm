#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``cast`` command — fetches and replays an asciicast v2 (.cast) recording."""

from __future__ import annotations

import json
import math
from collections import defaultdict

from provide.uterm.shell import _http
from provide.uterm.shell._output import CLEAR_SCREEN, PROMPT, error_msg
from provide.uterm.shell.commands._flags import FlagError, off_the_loop, speed
from provide.uterm.shell.commands.types import AnimatedResult

DEFAULT_FPS = 15.0
#: The most frames that a recording is cut into: 18 hours at the default speed.
MAX_FRAMES = 1_000_000


class CastError(Exception):
    """A recording that cannot be played; its text is what the user is told."""


async def cmd_cast(arg: str, *, send: _http.Send | None = None) -> list[str] | AnimatedResult:
    """Fetch and replay an asciicast v2 (.cast) file."""
    tokens = arg.split()
    url = ""
    loop = False
    fps = DEFAULT_FPS

    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok == "--loop":
            loop = True
            i += 1
        elif tok == "--fps" and i + 1 < len(tokens):
            try:
                fps = speed(tok, tokens[i + 1])
            except FlagError as exc:
                return [error_msg(str(exc)) + PROMPT]
            i += 2
        elif not tok.startswith("--"):
            url = tok
            i += 1
        else:
            return [error_msg(f"unknown flag: {tok}") + PROMPT]

    if not url:
        return [error_msg("usage: cast [--fps N] [--loop] <url>") + PROMPT]

    try:
        recording = await _http.download(url, send=send)
    except Exception as exc:
        return [error_msg(f"cannot fetch: {exc}") + PROMPT]

    try:
        frames = await off_the_loop(_frames, recording, fps)
    except CastError as exc:
        return [error_msg(str(exc)) + PROMPT]
    return AnimatedResult(frames=frames, fps=fps, loop=loop)


def _output_event(line: str) -> tuple[float, str] | None:
    """The time and the text of a line that records output."""
    try:
        event = json.loads(line)
        if isinstance(event, list) and len(event) >= 3 and event[1] == "o":
            at = float(event[0])
            return (at, str(event[2])) if math.isfinite(at) else None
    except (ValueError, TypeError, OverflowError, RecursionError):
        pass  # no event: skipped like any other line that is not output
    return None


def _frames(recording: bytes, fps: float) -> list[str]:
    """Cut an asciicast v2 recording into frames of equal length, the first of which clears the screen."""
    # Only at a newline: a line separator may stand in an event's text.
    lines = [line for line in recording.decode("utf-8", errors="replace").split("\n") if line.strip()]
    if not lines:
        raise CastError("empty cast file")

    try:
        header = json.loads(lines[0])
    except (ValueError, RecursionError) as exc:
        raise CastError(f"invalid cast header: {exc}") from None
    if not isinstance(header, dict):
        raise CastError("invalid cast header: header is not an object")
    if header.get("version") != 2:
        raise CastError(f"unsupported asciicast version: {header.get('version')}")

    events = [event for line in lines[1:] if (event := _output_event(line)) is not None]
    if not events:
        raise CastError("no output events in cast file")

    duration = 1.0 / fps
    slots = min((events[-1][0] + duration) / duration, MAX_FRAMES + 1)
    count = max(1, int(slots))
    if count > MAX_FRAMES:
        raise CastError(f"cast file is too long (more than {MAX_FRAMES} frames)")
    buckets: defaultdict[int, list[str]] = defaultdict(list)
    for at, text in events:
        # An event out of order is played in the first or the last frame at the latest.
        buckets[int(min(max(at / duration, 0), count - 1))].append(text)
    slices = ["".join(buckets[i]) if i in buckets else "" for i in range(count)]

    first = next((i for i, text in enumerate(slices) if text), None)
    if first is None:
        raise CastError("cast file has no displayable output")
    return [CLEAR_SCREEN, *slices[first:]]
