#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``fetch`` HTTP command — issues a request via the JS fetch API or urllib."""

from __future__ import annotations

from provide.uterm.shell import _http
from provide.uterm.shell._output import (
    GREEN,
    PROMPT,
    RED,
    RESET,
    YELLOW,
    error_msg,
)

#: As much of an answer as is shown, and as much as is read for it.
_SHOWN_CHARS = 800
_READ_BYTES = 4096


async def cmd_fetch(arg: str, *, send: _http.Send | None = None) -> list[str]:
    """Issue an HTTP request and return a formatted response preview."""
    if not arg:
        return [error_msg("usage: fetch [-X METHOD] <url> [body]") + PROMPT]

    method = "GET"
    rest = arg
    if rest == "-X" or rest.startswith(("-X ", "-X\t")):
        parts = rest[3:].lstrip().split(None, 1)
        if not parts:
            return [error_msg("usage: fetch [-X METHOD] <url> [body]") + PROMPT]
        method = parts[0].upper()
        rest = parts[1] if len(parts) > 1 else ""

    url_body = rest.split(None, 1)
    url = url_body[0] if url_body else ""
    body = url_body[1] if len(url_body) > 1 else None

    if not url:
        return [error_msg("usage: fetch [-X METHOD] <url> [body]") + PROMPT]

    try:
        answer = await _http.request(
            method, url, body=body, max_bytes=_READ_BYTES, timeout_s=_http.FETCH_TIMEOUT_S, send=send
        )
    except Exception as exc:
        return [error_msg(str(exc)) + PROMPT]

    text = answer.body.decode("utf-8", errors="replace")
    preview = text[:_SHOWN_CHARS].replace("\n", "\r\n")
    truncated = " …" if len(text) > _SHOWN_CHARS else ""
    color = GREEN if answer.status < 400 else YELLOW if answer.status < 500 else RED
    return [f"{color}HTTP {answer.status}{RESET}\r\n{preview}{truncated}\r\n" + PROMPT]
