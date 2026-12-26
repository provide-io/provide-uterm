#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``render`` command — converts an image URL into ANSI-art frames."""

from __future__ import annotations

from typing import Literal, cast

from provide.uterm.render.image import MAX_COLS, MAX_ROWS
from provide.uterm.shell import _http
from provide.uterm.shell._output import PROMPT, error_msg
from provide.uterm.shell.commands._flags import MAX_FPS, FlagError, off_the_loop, speed, whole_number
from provide.uterm.shell.commands.types import AnimatedResult

_USAGE = "usage: render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>"


async def cmd_render(arg: str, *, send: _http.Send | None = None) -> list[str] | AnimatedResult:
    """Fetch *arg*'s URL and convert it to ANSI frames."""
    if not arg:
        return [error_msg(_USAGE) + PROMPT]

    # Parse flags
    mode: Literal["truecolor", "256", "16"] = "truecolor"
    cols = 80
    rows = 24
    fps_override: float | None = None
    loop = False
    tokens = arg.split()
    url = ""
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok == "--mode" and i + 1 < len(tokens):
            _mode_raw = tokens[i + 1]
            if _mode_raw not in {"truecolor", "256", "16"}:
                return [error_msg(f"unknown mode {_mode_raw!r} (use truecolor, 256, or 16)") + PROMPT]
            # mypy does not narrow `str in {...}` to a Literal, so the cast stays for it.
            mode = cast('Literal["truecolor", "256", "16"]', _mode_raw)  # ty:ignore[redundant-cast]
            i += 2
        elif tok in {"--cols", "--rows", "--fps"} and i + 1 < len(tokens):
            try:
                if tok == "--cols":
                    cols = whole_number(tok, tokens[i + 1], MAX_COLS)
                elif tok == "--rows":
                    rows = whole_number(tok, tokens[i + 1], MAX_ROWS)
                else:
                    fps_override = speed(tok, tokens[i + 1])
            except FlagError as exc:
                return [error_msg(str(exc)) + PROMPT]
            i += 2
        elif tok == "--loop":
            loop = True
            i += 1
        elif not tok.startswith("--"):
            url = tok
            i += 1
        else:
            return [error_msg(f"unknown flag: {tok}") + PROMPT]

    if not url:
        return [error_msg(_USAGE) + PROMPT]

    try:
        data = await _http.download(url, send=send)
    except Exception as exc:
        return [error_msg(f"cannot fetch: {exc}") + PROMPT]

    # Convert to ANSI frames
    try:
        from provide.uterm.shell._render import image_to_ansi_frames

        frames, source_fps = await off_the_loop(image_to_ansi_frames, data, cols=cols, rows=rows, mode=mode)
    except ImportError as exc:
        return [error_msg(str(exc)) + PROMPT]
    except Exception as exc:
        return [error_msg(f"cannot decode image: {exc}") + PROMPT]

    fps_final = fps_override if fps_override is not None else min(source_fps, MAX_FPS)

    if len(frames) <= 1 or fps_final <= 0:
        return [frames[0] + PROMPT] if frames else [error_msg("empty image") + PROMPT]

    return AnimatedResult(frames=frames, fps=fps_final, loop=loop)
