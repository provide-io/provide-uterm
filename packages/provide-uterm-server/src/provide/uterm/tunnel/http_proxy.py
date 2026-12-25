#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""HTTP proxy helpers: body encoding, log formatting, and what is forwarded."""

from __future__ import annotations

import base64
from typing import TYPE_CHECKING, Any
from urllib.parse import quote

if TYPE_CHECKING:
    from collections.abc import Iterable, Mapping

BODY_MAX_BYTES = 256 * 1024  # 256 KB

BINARY_CONTENT_TYPES = frozenset(
    {
        "image/",
        "audio/",
        "video/",
        "application/octet-stream",
        "application/zip",
        "application/gzip",
        "application/pdf",
        "application/wasm",
        "font/",
    }
)

# What a terminal prints and does not act on. Percent signs are among them, so
# text that is already percent-encoded is left as it is.
_PRINTABLE_ASCII = "".join(map(chr, range(0x20, 0x7F)))

# Headers the proxy settles for its own connections: the client sets the first
# for the target and the last from the body actually sent, which an interceptor
# may have replaced.
_CONNECTION_REQUEST_HEADERS = frozenset({"host", "transfer-encoding", "content-length"})


def _is_binary(content_type: str) -> bool:
    ct = content_type.lower().split(";")[0].strip()
    return any(ct.startswith(prefix) for prefix in BINARY_CONTENT_TYPES)


def encode_body(body: bytes, content_type: str) -> dict[str, Any]:
    """Encode a request/response body per the spec rules."""
    result: dict[str, Any] = {"body_size": len(body)}
    if not body:
        return result
    if _is_binary(content_type):
        result["body_binary"] = True
        return result
    if len(body) > BODY_MAX_BYTES:
        result["body_truncated"] = True
        return result
    result["body_b64"] = base64.b64encode(body).decode("ascii")
    return result


def request_path(scope: Mapping[str, Any]) -> str:
    """Return the path of an ASGI request as it was sent.

    ``scope["path"]`` is percent-decoded: forwarding it turns ``%3F`` into the
    start of a query, and printing it hands the terminal whatever ``%1B`` began.
    """
    raw = scope.get("raw_path")
    return quote(scope["path"]) if raw is None else quote(raw, safe=_PRINTABLE_ASCII)


def forwarded_request_headers(headers: Mapping[str, str]) -> dict[str, str]:
    """Return the headers of a request that are passed on to the target."""
    return {name: value for name, value in headers.items() if name.lower() not in _CONNECTION_REQUEST_HEADERS}


def forwarded_response_headers(headers: Iterable[tuple[bytes, bytes]]) -> list[tuple[bytes, bytes]]:
    """Return the header lines of a response that are passed back, one for one.

    Repeats stay separate, because ``Set-Cookie`` cannot be joined with commas.
    The body is passed back decoded, so a length that counted its encoded form
    goes with the ``Content-Encoding`` it belonged to.
    """
    lines = list(headers)
    dropped = {b"transfer-encoding", b"content-encoding"}
    if any(name.lower() == b"content-encoding" for name, _ in lines):
        dropped.add(b"content-length")
    return [(name, value) for name, value in lines if name.lower() not in dropped]


def format_log_line(
    method: str,
    url: str,
    status: int | None,
    duration_ms: float | None,
    body_size: int,
) -> str:
    """Format a compact mitmproxy-style log line.

    The line is written to terminals, so anything in *method* or *url* that is
    not printable ASCII is percent-encoded.
    """
    method, url = (quote(text, safe=_PRINTABLE_ASCII, errors="replace") for text in (method, url))
    size_str = _human_size(body_size)
    if status is None:
        return f"→ {method} {url} ({size_str})"
    warn = " ⚠" if status >= 500 else ""
    dur = f"{duration_ms:.0f}ms" if duration_ms is not None else "?"
    return f"← {status} {method} {url} ({dur}, {size_str}){warn}"


def _human_size(n: int) -> str:
    if n < 1024:
        return f"{n}B"
    if n < 1024 * 1024:
        return f"{n / 1024:.1f}KB"
    return f"{n / (1024 * 1024):.1f}MB"
