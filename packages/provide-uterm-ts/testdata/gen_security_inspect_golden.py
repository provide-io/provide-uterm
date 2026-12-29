#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for what ``uterm inspect`` passes on.

* ``log_lines``: the line printed for a request. It reaches the local terminal
  and every viewer's, so whatever is not printable ASCII in the method or the
  URL is percent-encoded as UTF-8, and an existing percent sign is left alone.
* ``request_paths``: the path forwarded, reported and printed. ``raw`` is the
  path as it was sent (Latin-1 text here, one character a byte), null where the
  server only offers the decoded ``path``.
* ``request_headers``: which request headers go on to the target. The length is
  never one of them: the client counts the body it sends, which an interceptor
  may have replaced.
* ``response_headers``: which response header lines go back, in order and one
  for one. ``Set-Cookie`` lines are never joined, and a length that counted an
  encoded body is dropped with the ``Content-Encoding``.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_security_inspect_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from provide.uterm.tunnel import http_proxy

OUT = Path(__file__).with_name("security_inspect_golden.json")

# (name, method, url)
LOG_CASES: list[tuple[str, str, str]] = [
    ("ordinary", "GET", "/a?b=1&c=[2]#d"),
    ("already encoded", "GET", "/a%1b%5D0;t%07"),
    ("a title sequence", "GET", "/\x1b]0;owned\x07"),
    ("a line break", "GET", "/a\r\n← 200 GET /forged"),
    ("an eight-bit control", "GET", "/\x9b2J\x85"),
    ("a direction override", "GET", "/\u202egnp.exe"),
    ("letters outside ASCII", "GET", "/caf\u00e9/\U0001f600"),
    ("a space", "GET", "/a b"),
    ("delete", "GET", "/\x7f"),
    ("a method with an escape", "GET\x1b[2J", "/"),
]

# (name, decoded path, raw path)
PATH_CASES: list[tuple[str, str, str | None]] = [
    ("ordinary", "/a/b", "/a/b"),
    ("an escape", "/\x1b[2J", "/%1b[2J"),
    ("a question mark", "/a?b", "/a%3Fb"),
    ("a fragment mark", "/a#b", "/a%23b"),
    ("a slash", "/a/b", "/a%2Fb"),
    ("a percent sign", "/a%2Fb", "/a%252Fb"),
    ("a byte that is not ASCII", "/\ufffd", "/\xff"),
    ("only decoded, a question mark", "/a?b", None),
    ("only decoded, a percent sign", "/a%2Fb", None),
    ("only decoded, an escape", "/\x1b[2J", None),
    ("only decoded, a letter outside ASCII", "/caf\u00e9", None),
]

REQUEST_CASES: list[tuple[str, dict[str, str]]] = [
    ("ordinary", {"accept": "*/*", "cookie": "a=1", "x-custom": "1"}),
    ("a length", {"content-length": "5", "content-type": "text/plain"}),
    ("a length in capitals", {"Content-Length": "5", "X-A": "1"}),
    ("what belongs to this connection", {"host": "proxy", "transfer-encoding": "chunked", "x-a": "1"}),
]

RESPONSE_CASES: list[tuple[str, list[tuple[str, str]]]] = [
    ("two cookies", [("Set-Cookie", "a=1; Expires=Wed, 09 Jun 2027 10:18:14 GMT"), ("Set-Cookie", "b=2")]),
    ("cookies apart", [("set-cookie", "a=1"), ("x-a", "1"), ("Set-Cookie", "b=2")]),
    ("any other repeat", [("Via", "one"), ("Via", "two")]),
    ("a length", [("Content-Length", "2"), ("Content-Type", "text/plain")]),
    ("an encoded body", [("Content-Length", "29"), ("Content-Encoding", "gzip"), ("ETag", "x")]),
    ("a chunked body", [("Transfer-Encoding", "chunked"), ("ETag", "x")]),
]


def _response_case(name: str, headers: list[tuple[str, str]]) -> dict[str, Any]:
    forwarded = http_proxy.forwarded_response_headers([(k.encode(), v.encode()) for k, v in headers])
    return {"name": name, "headers": headers, "forwarded": [[k.decode(), v.decode()] for k, v in forwarded]}


def main() -> None:
    corpus = {
        "log_lines": [
            {"name": name, "method": method, "url": url, "line": http_proxy.format_log_line(method, url, 200, 1.0, 0)}
            for name, method, url in LOG_CASES
        ],
        "request_paths": [
            {
                "name": name,
                "path": path,
                "raw": raw,
                "forwarded": http_proxy.request_path(
                    {"path": path} if raw is None else {"path": path, "raw_path": raw.encode("latin-1")}
                ),
            }
            for name, path, raw in PATH_CASES
        ],
        "request_headers": [
            {"name": name, "headers": headers, "forwarded": http_proxy.forwarded_request_headers(headers)}
            for name, headers in REQUEST_CASES
        ],
        "response_headers": [_response_case(*case) for case in RESPONSE_CASES],
    }
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
