#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How the commands ask a server that was named: that one, with its token, and no other."""

from __future__ import annotations

import sys
import urllib.error
import urllib.request
from contextlib import suppress
from http.client import HTTPException
from typing import Any

from provide.uterm.json_nesting import loads

_MAX_RESPONSE_BYTES = 64 * 1024
_MAX_DETAIL_CHARS = 2048
_TEXT_FIELDS = ("tunnel_id", "session_id", "ws_endpoint", "share_url", "control_url", "worker_token")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Leave a redirect an answer, which is an error: urllib would take the token along to another host."""

    def redirect_request(self, *_args: Any, **_kwargs: Any) -> None:
        return None


def open_named(request: urllib.request.Request) -> Any:
    """Open *request* where it leads, and nowhere else.

    Raises ``urllib.error.HTTPError`` for a redirect, as for every answer that is no success.
    """
    return urllib.request.build_opener(_NoRedirect).open(request, timeout=30)


def _detail(text: str) -> str:
    return "".join(ch for ch in text if ch >= " " and not "\x7f" <= ch <= "\x9f")[:_MAX_DETAIL_CHARS]


def register_tunnel(request: urllib.request.Request) -> dict[str, Any]:
    """Return one bounded registration reply for share, inspect or tunnel."""
    try:
        with open_named(request) as response:
            body = response.read(_MAX_RESPONSE_BYTES + 1)
    except urllib.error.HTTPError as exc:
        detail = ""
        with exc, suppress(OSError, HTTPException):
            raw = exc.read(_MAX_RESPONSE_BYTES + 1)
            if len(raw) <= _MAX_RESPONSE_BYTES:
                detail = _detail(raw.decode(errors="replace"))
        print(f"error: tunnel creation failed (HTTP {exc.code}): {detail}", file=sys.stderr)
        raise SystemExit(1) from exc
    except (OSError, HTTPException) as exc:
        reason = exc.reason if isinstance(exc, urllib.error.URLError) else exc
        print(f"error: cannot reach server: {_detail(str(reason))}", file=sys.stderr)
        raise SystemExit(1) from exc

    if len(body) <= _MAX_RESPONSE_BYTES:
        with suppress(ValueError):
            info = loads(body.decode("utf-8"))
            if isinstance(info, dict) and all(
                info.get(key) is None or isinstance(info[key], str) for key in _TEXT_FIELDS
            ):
                return info
    print("error: invalid tunnel response", file=sys.stderr)
    raise SystemExit(1)
