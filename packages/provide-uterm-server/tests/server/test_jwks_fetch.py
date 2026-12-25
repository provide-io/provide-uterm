#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The issuer's keys are fetched from ``auth.jwt_jwks_url`` and from nowhere else."""

from __future__ import annotations

import asyncio
import gzip
import json
import socket
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace
from typing import TYPE_CHECKING, Any
from unittest.mock import AsyncMock

import jwt
import pytest
from cryptography.hazmat.primitives.asymmetric import ec
from jwt.algorithms import ECAlgorithm

from provide.uterm.server import _http, auth, jwks
from provide.uterm.server.jwks import JwksClient
from provide.uterm.server.models import AuthConfig

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

_NAME = "idp.example"
_KEY = ec.generate_private_key(ec.SECP256R1())


def _key_set(kid: str = "k1") -> bytes:
    return json.dumps({"keys": [{**ECAlgorithm.to_jwk(_KEY.public_key(), as_dict=True), "kid": kid}]}).encode()


def _token(kid: str = "k1") -> str:
    config = AuthConfig()
    claims = {"sub": "alice", "exp": time.time() + 60, "iss": config.jwt_issuer, "aud": config.jwt_audience}
    return jwt.encode(claims, _KEY, algorithm="ES256", headers={"kid": kid})


class _Issuer:
    """An HTTP server on a loopback port that keeps the request lines it got."""

    def __init__(self) -> None:
        self.requests: list[str] = []
        self.answer: Callable[[BaseHTTPRequestHandler], None] = lambda handler: self.send(handler, _key_set())
        self.port = 0

    @staticmethod
    def send(handler: BaseHTTPRequestHandler, body: bytes, status: int = 200, **headers: str) -> None:
        handler.send_response(status)
        for name, value in headers.items():
            handler.send_header(name, value)
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    @contextmanager
    def listening(self) -> Iterator[None]:
        issuer = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                issuer.requests.append(self.requestline)
                issuer.answer(self)

            def log_message(self, *args: Any) -> None:
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True)
        thread.start()
        try:
            yield
        finally:
            server.shutdown()
            server.server_close()


@pytest.fixture
def issuer(monkeypatch: pytest.MonkeyPatch) -> Iterator[_Issuer]:
    # The guard is told the address; by the time of the dial the name is gone.
    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1",)))
    real = socket.getaddrinfo

    def rebound(host: Any, *args: Any, **kwargs: Any) -> Any:
        if host in (_NAME, _NAME.encode()):
            raise socket.gaierror("rebound")
        return real(host, *args, **kwargs)

    monkeypatch.setattr("socket.getaddrinfo", rebound)
    for name in ("http_proxy", "https_proxy", "all_proxy"):
        monkeypatch.setenv(name, "http://127.0.0.1:1")
    monkeypatch.setenv("no_proxy", "")
    server = _Issuer()
    with server.listening():
        yield server


def _client(issuer: _Issuer, **options: Any) -> JwksClient:
    return JwksClient(f"http://{_NAME}:{issuer.port}/jwks", **options)


def test_the_checked_address_is_dialled_and_an_ambient_proxy_is_not(issuer: _Issuer) -> None:
    client = _client(issuer)
    assert client.get_signing_key("k1").key_id == "k1"
    assert client.get_signing_key_from_jwt(_token()).key_id == "k1"
    assert issuer.requests == ["GET /jwks HTTP/1.1"]  # the set is kept


def test_a_redirect_is_not_followed(issuer: _Issuer) -> None:
    issuer.answer = lambda handler: _Issuer.send(handler, b"", 302, Location=f"http://{_NAME}:{issuer.port}/elsewhere")
    with pytest.raises(jwt.PyJWKClientConnectionError, match="could not be fetched: HTTP 302$"):
        _client(issuer).get_signing_key("k1")
    assert issuer.requests == ["GET /jwks HTTP/1.1"]


@pytest.mark.parametrize("address", ["169.254.169.254", "::ffff:169.254.169.254", "100.100.100.200"])
def test_a_metadata_address_is_never_dialled(issuer: _Issuer, address: str, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("127.0.0.1", address)))
    with pytest.raises(jwt.PyJWKClientConnectionError, match="blocked metadata address"):
        _client(issuer).get_signing_key("k1")
    assert issuer.requests == []


def test_the_operators_proxy_is_used(issuer: _Issuer) -> None:
    client = JwksClient("http://issuer.invalid/jwks", egress_proxy_url=f"http://127.0.0.1:{issuer.port}")
    assert client.get_signing_key("k1").key_id == "k1"
    assert issuer.requests == ["GET http://issuer.invalid/jwks HTTP/1.1"]


def test_an_answer_has_a_largest_size(issuer: _Issuer) -> None:
    padded = _key_set().ljust(_http.MAX_ANSWER_BYTES)
    issuer.answer = lambda handler: _Issuer.send(handler, padded)
    assert _client(issuer).get_signing_key("k1").key_id == "k1"
    issuer.answer = lambda handler: _Issuer.send(handler, padded + b" ")
    with pytest.raises(jwt.PyJWKClientConnectionError, match="the answer is longer than 1048576 bytes"):
        _client(issuer).get_signing_key("k1")


def test_a_compressed_answer_is_not_asked_for(issuer: _Issuer) -> None:
    accepted: list[str | None] = []

    def answer(handler: BaseHTTPRequestHandler) -> None:
        accepted.append(handler.headers["Accept-Encoding"])
        _Issuer.send(handler, _key_set())

    issuer.answer = answer
    _client(issuer).get_signing_key("k1")
    assert accepted == ["identity"]
    issuer.answer = lambda handler: _Issuer.send(handler, gzip.compress(_key_set()), **{"Content-Encoding": "gzip"})
    with pytest.raises(jwt.PyJWKClientConnectionError, match="the answer is compressed"):
        _client(issuer).get_signing_key("k1")


def test_an_answer_that_trickles_is_given_up_on(issuer: _Issuer, monkeypatch: pytest.MonkeyPatch) -> None:
    """Each byte comes in time; all of them together do not."""
    monkeypatch.setattr(jwks, "_FETCH_TIMEOUT_S", 0.5)
    over = threading.Event()

    def trickle(handler: BaseHTTPRequestHandler) -> None:
        handler.send_response(200)
        handler.end_headers()
        while not over.wait(0.05):
            try:
                handler.wfile.write(b" ")
            except OSError:
                return

    issuer.answer = trickle
    started = time.monotonic()
    with pytest.raises(jwt.PyJWKClientConnectionError, match="could not be fetched: timed out$"):
        _client(issuer).get_signing_key("k1")
    assert time.monotonic() - started < 5
    over.set()


def test_a_resolver_that_hangs_is_given_up_on(issuer: _Issuer, monkeypatch: pytest.MonkeyPatch) -> None:
    """A lookup cannot be cancelled, and a loop does not close before its threads are done."""
    monkeypatch.setattr(jwks, "_FETCH_TIMEOUT_S", 0.2)
    over = threading.Event()

    async def hang(_host: str) -> tuple[str, ...]:
        await asyncio.to_thread(over.wait, 20)
        return ()

    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", hang)
    started = time.monotonic()
    with pytest.raises(jwt.PyJWKClientConnectionError, match="timed out$"):
        _client(issuer).get_signing_key("k1")
    assert time.monotonic() - started < 5
    over.set()


def test_a_failed_fetch_stands_for_a_while(issuer: _Issuer, monkeypatch: pytest.MonkeyPatch) -> None:
    now = [100.0]
    monkeypatch.setattr(jwks, "time", SimpleNamespace(monotonic=lambda: now[0]))
    issuer.answer = lambda handler: _Issuer.send(handler, b"", 503)
    client = _client(issuer)
    with pytest.raises(jwt.PyJWKClientConnectionError, match="HTTP 503"):
        client.get_signing_key("k1")
    issuer.answer = lambda handler: _Issuer.send(handler, _key_set())
    now[0] += 4.9
    with pytest.raises(jwt.PyJWKClientConnectionError, match="a moment ago"):
        client.get_signing_key("k1")
    assert len(issuer.requests) == 1
    now[0] += 0.1
    assert client.get_signing_key("k1").key_id == "k1"
    # The failure is over: an expired set is fetched again without a wait.
    assert client.jwk_set_cache is not None
    client.jwk_set_cache = type(client.jwk_set_cache)(300)
    assert client.get_signing_key("k1").key_id == "k1"
    assert len(issuer.requests) == 3


@pytest.mark.parametrize("body", [b"not json", b"[]", b'{"keys": []}'])
def test_an_answer_that_is_no_key_set_is_a_failure(issuer: _Issuer, body: bytes) -> None:
    issuer.answer = lambda handler: _Issuer.send(handler, body)
    with pytest.raises(jwt.PyJWKClientConnectionError, match="could not be fetched"):
        _client(issuer).get_signing_key("k1")


def test_an_unknown_key_id_does_not_cause_a_second_fetch(issuer: _Issuer) -> None:
    client = _client(issuer)
    for kid in ("made-up", "another", "k1"):
        if kid == "k1":
            assert client.get_signing_key(kid).key_id == kid
        else:
            with pytest.raises(jwt.PyJWKClientError, match="Unable to find a signing key"):
                client.get_signing_key(kid)
    assert len(issuer.requests) == 1


def test_a_withdrawn_key_stops_verifying(issuer: _Issuer) -> None:
    client = _client(issuer)
    assert client.get_signing_key("k1").key_id == "k1"
    issuer.answer = lambda handler: _Issuer.send(handler, _key_set("k2"))
    assert client.jwk_set_cache is not None
    assert client.jwk_set_cache.lifespan == 300
    client.jwk_set_cache = type(client.jwk_set_cache)(300)  # as when it is over
    with pytest.raises(jwt.PyJWKClientError, match="Unable to find a signing key"):
        client.get_signing_key("k1")


def test_an_error_does_not_name_the_credentials_of_the_url(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr("provide.uterm.server.egress._resolve_cached", AsyncMock(return_value=("169.254.169.254",)))
    client = JwksClient("https://user:hunter2@idp.example/jwks?key=hunter3")
    with pytest.raises(jwt.PyJWKClientConnectionError) as refused:
        client.get_signing_key("k1")
    assert "idp.example" in str(refused.value)
    assert "hunter" not in str(refused.value)
    assert refused.value.__cause__ is None


@pytest.mark.parametrize("resolve", [auth.resolve_http_principal, auth.resolve_ws_principal])
async def test_the_server_keeps_serving_while_it_fetches(issuer: _Issuer, resolve: Any) -> None:
    release = threading.Event()

    def answer(handler: BaseHTTPRequestHandler) -> None:
        release.wait(10)
        _Issuer.send(handler, _key_set())

    issuer.answer = answer
    auth._JWKS_CLIENT_CACHE.clear()
    config = AuthConfig(jwt_algorithms=["ES256"], worker_bearer_token="w" * 32)
    config.jwt_jwks_url = f"http://{_NAME}/jwks"
    state = SimpleNamespace(
        uterm_config=SimpleNamespace(security=SimpleNamespace(egress_proxy_url=f"http://127.0.0.1:{issuer.port}"))
    )
    connection: Any = SimpleNamespace(
        headers={"authorization": f"Bearer {_token()}"}, cookies={}, app=SimpleNamespace(state=state)
    )
    asyncio.get_running_loop().call_later(0.05, release.set)  # only a loop that runs gets here
    started = time.monotonic()
    principal = await resolve(connection, config)
    auth._JWKS_CLIENT_CACHE.clear()
    assert principal.subject_id == "alice"
    assert time.monotonic() - started < 5
    assert issuer.requests == [f"GET http://{_NAME}/jwks HTTP/1.1"]
