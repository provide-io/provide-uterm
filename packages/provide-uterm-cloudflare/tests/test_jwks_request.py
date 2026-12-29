#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How the worker asks for the keys its tokens are verified with.

The rows are the ones the server's own fetch is held to. Each runs twice: with
the ``fetch`` of a Worker, which is played by :class:`_Js`, and without one.
"""

from __future__ import annotations

import asyncio
import json
import sys
import threading
from collections.abc import Iterator
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from provide.uterm.cloudflare.auth import jwt as jwt_mod

_TESTDATA = Path(__file__).resolve().parents[2] / "provide-uterm-ts" / "testdata"
FETCH: dict[str, Any] = json.loads((_TESTDATA / "security_identity_golden.json").read_text(encoding="utf-8"))[
    "jwks_fetch"
]


@pytest.fixture(autouse=True)
def _requests_are_made_as_at_the_edge() -> None:
    """Nothing of the edge here: whether there is a ``js`` is what these tests choose."""


class _Endpoint(ThreadingHTTPServer):
    """An endpoint that answers with *row*, and with a good set wherever that leads to."""

    daemon_threads = True

    def __init__(self, row: dict[str, Any], *, stalls: bool = False) -> None:
        endpoint = self
        self.asked: list[str] = []
        self.stopped = threading.Event()

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                endpoint.asked.append(f"{self.command} {self.path}")
                self.send_response(row["status"] if self.path == "/jwks" else 200)
                if "Location" in row["headers"]:
                    self.send_header("Location", "/elsewhere")
                self.end_headers()
                if stalls:
                    while not endpoint.stopped.wait(0.02):
                        self.wfile.write(b" ")
                self.wfile.write(row["body"].encode().ljust(row["padded_to"]))

            def log_message(self, *_args: object) -> None:
                pass

        super().__init__(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server_port}/jwks"

    def __enter__(self) -> _Endpoint:
        threading.Thread(target=self.serve_forever, args=(0.01,), daemon=True).start()
        return self

    def __exit__(self, *_exc: object) -> None:
        self.stopped.set()
        self.shutdown()
        self.server_close()


class _Js(SimpleNamespace):
    """The ``js`` module of a Worker, as far as a fetch needs it."""

    def __init__(self, row: dict[str, Any]) -> None:
        self.asked: list[str] = []
        self.cancelled = False
        self.sent = 0
        self.row = row
        super().__init__(AbortSignal=SimpleNamespace(timeout=lambda ms: ("after", ms)))

    async def fetch(self, url: str, **options: Any) -> Any:
        assert options == {"redirect": "manual", "signal": ("after", jwt_mod._JWKS_FETCH_TIMEOUT_S * 1000)}
        self.asked.append(f"GET {url}")
        body = self.row["body"].encode().ljust(self.row["padded_to"])
        parts = [body[start : start + 65536] for start in range(0, len(body), 65536)]
        return SimpleNamespace(status=self.row["status"], body=SimpleNamespace(getReader=lambda: self._reader(parts)))

    def _reader(self, parts: list[bytes]) -> Any:
        async def read() -> Any:
            if self.sent == len(parts):
                return SimpleNamespace(done=True)
            part = parts[self.sent]
            self.sent += 1
            return SimpleNamespace(done=False, value=SimpleNamespace(to_py=lambda: memoryview(part)))

        async def cancel() -> None:
            self.cancelled = True

        return SimpleNamespace(read=read, cancel=cancel)


@pytest.fixture(autouse=True)
def _nothing_remembered() -> Iterator[None]:
    yield
    jwt_mod._JWKS_CACHE.clear()
    jwt_mod._JWKS_RETRY_AFTER.clear()


async def _key(url: str) -> str | None:
    try:
        return str(jwt_mod._find_jwk(await jwt_mod._request_jwks(url), "k1", "RS256")["kid"])
    except Exception:
        return None


@pytest.mark.parametrize("row", FETCH["cases"], ids=lambda row: row["name"])
async def test_without_a_worker(row: dict[str, Any]) -> None:
    with _Endpoint(row) as endpoint:
        assert await _key(endpoint.url) == row["key"]
        assert endpoint.asked == ["GET /jwks"]


@pytest.mark.parametrize("row", FETCH["cases"], ids=lambda row: row["name"])
async def test_in_a_worker(monkeypatch: pytest.MonkeyPatch, row: dict[str, Any]) -> None:
    js = _Js(row)
    monkeypatch.setitem(sys.modules, "js", js)  # type: ignore[arg-type]  # ty: ignore[invalid-argument-type]
    assert await _key("https://idp.example/jwks") == row["key"]
    assert js.asked == row["requests"]


async def test_a_worker_stops_reading_an_endless_answer(monkeypatch: pytest.MonkeyPatch) -> None:
    js = _Js({"status": 200, "body": "", "padded_to": 100 * 65536})
    monkeypatch.setitem(sys.modules, "js", js)  # type: ignore[arg-type]  # ty: ignore[invalid-argument-type]
    with pytest.raises(ConnectionError, match="longer than 1048576 bytes"):
        await jwt_mod._request_jwks("https://idp.example/jwks")
    assert (js.cancelled, js.sent) == (True, 17)


async def test_a_worker_takes_an_answer_without_a_body_for_none(monkeypatch: pytest.MonkeyPatch) -> None:
    async def fetch(_url: str, **_options: Any) -> Any:
        return SimpleNamespace(status=200, body=None)

    js = SimpleNamespace(fetch=fetch, AbortSignal=SimpleNamespace(timeout=lambda ms: ms))
    monkeypatch.setitem(sys.modules, "js", js)  # type: ignore[arg-type]  # ty: ignore[invalid-argument-type]
    with pytest.raises(ValueError, match="Expecting value"):
        await jwt_mod._request_jwks("https://idp.example/jwks")


async def test_an_answer_that_never_ends_is_given_up(monkeypatch: pytest.MonkeyPatch) -> None:
    """The limit is on the whole fetch, not on each wait for the next byte."""
    monkeypatch.setattr(jwt_mod, "_JWKS_FETCH_TIMEOUT_S", 0.2)
    with _Endpoint({"status": 200, "headers": {}, "body": "{}", "padded_to": 0}, stalls=True) as endpoint:
        with pytest.raises(TimeoutError):
            await asyncio.wait_for(jwt_mod._request_jwks(endpoint.url), 5)


async def test_a_set_that_is_none_does_not_replace_the_one_held(monkeypatch: pytest.MonkeyPatch) -> None:
    held = {"keys": [{"kid": "k1"}]}
    monkeypatch.setitem(sys.modules, "js", _Js({"status": 200, "body": "[]", "padded_to": 0}))  # type: ignore[arg-type]  # ty: ignore[invalid-argument-type]
    url = "https://idp.example/jwks"
    now = jwt_mod.time.monotonic()
    jwt_mod._JWKS_CACHE[url] = (now - jwt_mod._JWKS_CACHE_TTL_S - 1, held)
    assert await jwt_mod._fetch_jwks(url) == held


def test_the_limits_are_the_ones_of_the_server() -> None:
    assert FETCH["limits"]["fetch_s"] == jwt_mod._JWKS_FETCH_TIMEOUT_S
    assert FETCH["limits"]["answer_bytes"] == jwt_mod._JWKS_MAX_BYTES
