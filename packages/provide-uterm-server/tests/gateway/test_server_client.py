#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What an SSH gateway asks of the server, and what it makes of strange answers."""

from __future__ import annotations

import asyncio
import datetime as dt
import ipaddress
import json
import ssl
import zlib
from contextlib import asynccontextmanager
from typing import TYPE_CHECKING, Any
from unittest import mock

import jwt
import pytest
import websockets
from cryptography import x509
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.hashes import SHA256
from cryptography.hazmat.primitives.serialization import Encoding, NoEncryption, PrivateFormat
from cryptography.x509.oid import NameOID
from httpx2 import Timeout

from provide.uterm.gateway import server_client
from provide.uterm.gateway.server_client import (
    NoAnswerError,
    NoSshLoginError,
    NotLetInError,
    NotOpenedError,
    Person,
    ServerClient,
    Session,
    Visitor,
    http_client,
    tls_context,
)

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator
    from pathlib import Path

KEY = ec.generate_private_key(ec.SECP256R1())
VISITOR = Visitor("SHA256:" + "A" * 43, "192.0.2.7")
PERSON = {"subject": "alice", "role": "viewer", "sessions": [{"session_id": "s", "display_name": "S"}]}


def _answer(status: int = 200, body: Any = None, *headers: str) -> bytes:
    content = body if isinstance(body, bytes) else json.dumps(body).encode()
    lines = [f"HTTP/1.1 {status} X", f"Content-Length: {len(content)}", "Connection: close", *headers, "", ""]
    return "\r\n".join(lines).encode() + content


@asynccontextmanager
async def _server(
    answer: bytes, *, tls: ssl.SSLContext | None = None, slowly: bytes = b""
) -> AsyncGenerator[tuple[str, list[str]]]:
    """Answers every request with *answer* and, a byte at a time, *slowly*; and keeps what it was asked."""
    asked: list[str] = []
    # A writer that nobody holds is closed.
    silent: list[asyncio.StreamWriter] = []

    async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        asked.append((await reader.readuntil(b"\r\n\r\n")).decode())
        writer.write(answer)
        for byte in slowly:
            await asyncio.sleep(0.05)
            writer.write(bytes([byte]))
        await writer.drain()
        if answer.endswith(b"..."):
            silent.append(writer)
        else:
            writer.close()

    server = await asyncio.start_server(serve, "127.0.0.1", 0, ssl=tls)
    try:
        yield f"127.0.0.1:{server.sockets[0].getsockname()[1]}", asked
    finally:
        for writer in silent:
            writer.close()
        server.close()


@asynccontextmanager
async def _client(
    answer: bytes, *, slowly: bytes = b"", **settings: Any
) -> AsyncGenerator[tuple[ServerClient, list[str]]]:
    async with _server(answer, slowly=slowly) as (address, asked):
        client = ServerClient(f"http://{address}", "office", KEY, **settings)
        try:
            yield client, asked
        finally:
            await client.aclose()


def _claims(request: str, audience: str) -> dict[str, Any]:
    [header] = [line for line in request.split("\r\n") if line.startswith("Authorization:")]
    scheme, token = header.split(": ", 1)[1].split(" ")
    assert scheme == "UtermGateway"
    claims: dict[str, Any] = jwt.decode(
        token,
        KEY.public_key(),
        algorithms=["ES256"],
        audience=audience,
        options={"verify_exp": False, "verify_iat": False},
    )
    return claims


# --- where it goes ---------------------------------------------------------------


@pytest.mark.parametrize(
    ("url", "said"),
    [
        ("http://uterm.example.com", "the server's address must be https, unless its host is loopback"),
        ("ftp://127.0.0.1", "must be an http(s) URL without a user, a query or a fragment"),
        ("", "must be an http(s) URL without a user, a query or a fragment"),
        ("https://a@b.example", "must be an http(s) URL without a user, a query or a fragment"),
        ("https://h/?x", "must be an http(s) URL without a user, a query or a fragment"),
    ],
)
def test_a_pass_goes_to_no_unsafe_address(url: str, said: str) -> None:
    with pytest.raises(ValueError, match=r"\S") as refused:
        ServerClient(url, "office", KEY)
    assert str(refused.value) == said


def test_a_server_is_asked_and_nobody_else() -> None:
    client = http_client(tls_context(None))
    assert client.timeout == Timeout(server_client.ANSWER_TIMEOUT_S)
    assert (client.trust_env, client.follow_redirects) == (False, False)


@pytest.mark.parametrize("gateway_id", ["", "Office", "-x", "a" * 64])
def test_an_id_that_no_server_takes_is_refused(gateway_id: str) -> None:
    with pytest.raises(ValueError, match="a gateway's id is") as refused:
        ServerClient("https://uterm.example.com", gateway_id, KEY)
    assert str(refused.value) == "a gateway's id is 1 to 63 of a-z, 0-9 and -, and does not begin with -"


def test_the_page_for_keys_is_below_the_address_of_the_server() -> None:
    client = ServerClient("https://Uterm.example.com:443/base/", "office", KEY)
    assert client.url == "https://uterm.example.com/base"
    assert client.keys_page == "https://uterm.example.com/base/app/ssh-keys"
    assert ServerClient("https://h.example/X", "office", KEY).url == "https://h.example/X"


# --- the questions ---------------------------------------------------------------


async def test_each_question_carries_a_pass_of_its_own() -> None:
    async with _client(_answer(body={"known": True}), clock=lambda: 1_800_000_000.5) as (client, asked):
        assert await client.is_known(VISITOR) is True
        assert await client.is_known(VISITOR) is True
        first, second = (_claims(request, client.url) for request in asked)
    assert asked[0].startswith("POST /api/gateway/key HTTP/1.1\r\n")
    assert first.pop("jti") != second.pop("jti")
    assert (
        first
        == second
        == {
            "iss": "office",
            "aud": client.url,
            "iat": 1_800_000_000,
            "exp": 1_800_000_030,
            "act": "key",
            "fp": VISITOR.fingerprint,
            "ip": VISITOR.address,
        }
    )


async def test_who_somebody_is() -> None:
    async with _client(_answer(body=PERSON)) as (client, asked):
        assert await client.person(VISITOR) == Person("alice", "viewer", (Session("s", "S"),))
        assert _claims(asked[0], client.url)["act"] == "sessions"
    assert asked[0].startswith("GET /api/gateway/sessions HTTP/1.1\r\n")
    assert "\r\nAccept-Encoding: identity\r\n" in asked[0]


@pytest.mark.parametrize("too_much", [0, 1])
async def test_an_answer_may_be_long_but_not_longer(too_much: int) -> None:
    room = server_client.MAX_ANSWER_BYTES + too_much
    async with _client(_answer(body=json.dumps({"known": True}).encode().rjust(room))) as (client, _asked):
        if too_much:
            with pytest.raises(NoAnswerError):
                await client.is_known(VISITOR)
        else:
            assert await client.is_known(VISITOR)


async def test_an_answer_that_never_stops_coming_is_not_waited_for(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(server_client, "ANSWER_TIMEOUT_S", 0.3)
    said = json.dumps({"known": True}).encode().rjust(40)
    head = b"HTTP/1.1 200 OK\r\nContent-Length: 40\r\nConnection: close\r\n\r\n"
    async with _client(head, slowly=said) as (client, _asked):
        with pytest.raises(NoAnswerError):
            await client.is_known(VISITOR)


async def test_a_terminal_that_does_not_open_is_not_waited_for(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(server_client, "ANSWER_TIMEOUT_S", 0.3)
    async with asyncio.timeout(5), _client(b"HTTP/1.1 101 ...") as (client, _asked):
        with pytest.raises(NoAnswerError):
            await client._dial(VISITOR, "s")


async def test_what_is_said_with_a_question_goes_along() -> None:
    async with _server(_answer(body={})) as (address, asked), http_client(tls_context(None)) as http:
        assert await server_client.ask(http, "POST", f"http://{address}/", "x", json={"name": "laptop"}) == (200, {})
    assert "\r\nContent-Length: 17\r\n" in asked[0]


async def test_the_questions_are_these_two(monkeypatch: pytest.MonkeyPatch) -> None:
    ask = mock.AsyncMock(return_value=(200, {"known": True} | PERSON))
    monkeypatch.setattr(server_client, "ask", ask)
    client = ServerClient("http://localhost/x", "office", KEY)
    await client.is_known(VISITOR)
    await client.person(VISITOR)
    assert [call.args[1:3] for call in ask.await_args_list] == [
        ("POST", "http://localhost/x/api/gateway/key"),
        ("GET", "http://localhost/x/api/gateway/sessions"),
    ]


async def test_the_log_says_why_there_was_no_answer(monkeypatch: pytest.MonkeyPatch) -> None:
    said = mock.Mock()
    monkeypatch.setattr(server_client, "logger", said)
    for status, body in ((418, {"known": True}), (418, b"no")):
        async with _client(_answer(status, body)) as (client, _asked):
            for question in (client.is_known(VISITOR), client.person(VISITOR), client._dial(VISITOR, "s")):
                with pytest.raises(NoAnswerError):
                    await question
    async with _client(b"") as (client, _asked):
        with pytest.raises(NoAnswerError):
            await client._dial(VISITOR, "s")
    assert said.warning.call_args_list == [
        mock.call("gateway_key_not_checked status=%d", 418),
        mock.call("gateway_sessions_not_told status=%d", 418),
        mock.call("gateway_terminal_refused status=%d", 418),
        mock.call("gateway_no_answer error=%s", "JSONDecodeError"),
        mock.call("gateway_no_answer error=%s", "JSONDecodeError"),
        mock.call("gateway_terminal_refused status=%d", 418),
        mock.call("gateway_no_terminal error=%s", "InvalidMessage"),
    ]


@pytest.mark.parametrize("body", [b"not found", {"detail": "Not Found"}, {"known": True} | PERSON, []])
async def test_a_server_without_the_doors_has_no_ssh_login(body: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    said = mock.Mock()
    monkeypatch.setattr(server_client, "logger", said)
    async with _client(_answer(404, body)) as (client, _asked):
        with pytest.raises(NoSshLoginError):
            await client.is_known(VISITOR)
        with pytest.raises(NoSshLoginError):
            await client.person(VISITOR)
        # A session that is gone says nothing about the login.
        with pytest.raises(NoAnswerError) as gone:
            await client._dial(VISITOR, "s")
    assert not isinstance(gone.value, NoSshLoginError)
    no_login = mock.call("gateway_no_ssh_login")
    assert said.warning.call_args_list == [no_login, no_login, mock.call("gateway_terminal_refused status=%d", 404)]


async def test_what_is_too_long_is_no_answer_whatever_its_status() -> None:
    async with _client(_answer(404, b" " * (server_client.MAX_ANSWER_BYTES + 1))) as (client, _asked):
        with pytest.raises(NoAnswerError) as raised:
            await client.is_known(VISITOR)
    assert not isinstance(raised.value, NoSshLoginError)


async def test_the_key_is_not_known() -> None:
    async with _client(_answer(body={"known": False})) as (client, _asked):
        assert await client.is_known(VISITOR) is False


async def test_nobody_is_let_in_who_may_not() -> None:
    async with _client(_answer(401, {"detail": "authentication required"})) as (client, _asked):
        with pytest.raises(NotLetInError):
            await client.person(VISITOR)
        with pytest.raises(NotLetInError):
            async with client.terminal(VISITOR, "s"):
                pass
        # At this door it is the gateway that is not let in, which says nothing about the key.
        with pytest.raises(NoAnswerError):
            await client.is_known(VISITOR)


@pytest.mark.parametrize(
    "answer",
    [
        _answer(429, {"detail": "too many requests"}),
        _answer(503, {"detail": "the server has just started: try again in a moment"}),
        _answer(500, {"known": True} | PERSON),
        _answer(201, {"known": True} | PERSON),
        _answer(body={}),
        _answer(body=[]),
        _answer(body=None),
        _answer(body={"known": "true", "subject": 5, "role": "viewer", "sessions": []}),
        _answer(body={"known": 1, "subject": "alice", "role": None, "sessions": []}),
        _answer(body={"subject": "alice", "role": "viewer", "sessions": None}),
        _answer(body={"subject": "alice", "role": "viewer", "sessions": ["s"]}),
        _answer(body={"subject": "alice", "role": "viewer", "sessions": [{"session_id": "s"}]}),
        _answer(body={"subject": "alice", "role": "viewer", "sessions": [{"session_id": 5, "display_name": "S"}]}),
        _answer(body={"subject": "alice", "role": "viewer", "sessions": [{"session_id": "s", "display_name": 5}]}),
        _answer(body=b"known"),
        _answer(body=b"[" * 100_000),
        _answer(200, zlib.compress(json.dumps({"known": True} | PERSON).encode()), "Content-Encoding: deflate"),
        _answer(302, {"known": True} | PERSON, "Location: /api/gateway/elsewhere"),
        _answer(body=b" " * (server_client.MAX_ANSWER_BYTES + 1) + json.dumps({"known": True} | PERSON).encode()),
        b"",
        b"SSH-2.0-x\r\n",
        # The rest never comes.
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n...",
    ],
    ids=lambda answer: str(len(answer)),
)
async def test_what_is_no_answer_is_never_taken_for_a_yes(answer: bytes, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(server_client, "ANSWER_TIMEOUT_S", 0.5)
    async with asyncio.timeout(8), _client(answer) as (client, asked):
        with pytest.raises(NoAnswerError):
            await client.is_known(VISITOR)
        with pytest.raises(NoAnswerError):
            await client.person(VISITOR)
        with pytest.raises(NoAnswerError):
            async with client.terminal(VISITOR, "s"):
                pass
        # No redirect was followed. On a busy machine a request may not even arrive in time.
        assert "elsewhere" not in "".join(asked)


async def test_a_terminal_that_is_not_for_the_visitor_is_not_opened() -> None:
    """Which is known before the upgrade, and is no lost connection that comes back."""
    async with _client(_answer(403, {"detail": "insufficient privileges"})) as (client, _asked):
        with pytest.raises(NotOpenedError):
            async with client.terminal(VISITOR, "s"):
                pass


async def test_a_server_that_is_not_there_gives_no_answer() -> None:
    async with _server(b"") as (address, _asked):
        pass
    client = ServerClient(f"http://{address}", "office", KEY)
    with pytest.raises(NoAnswerError):
        await client.is_known(VISITOR)
    with pytest.raises(NoAnswerError):
        async with client.terminal(VISITOR, "s"):
            pass


async def test_a_terminal_may_send_much_at_once_but_not_more(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(server_client, "MAX_FRAME_BYTES", 2 * 1024 * 1024)

    async def send(socket: websockets.ServerConnection) -> None:
        for more in (0, 1):
            await socket.send("x" * (server_client.MAX_FRAME_BYTES + more))
        await socket.wait_closed()

    async with websockets.serve(send, "127.0.0.1", 0) as server:
        client = ServerClient(f"http://127.0.0.1:{next(iter(server.sockets)).getsockname()[1]}", "office", KEY)
        async with client.terminal(VISITOR, "s") as terminal:
            assert len(await terminal.recv()) == server_client.MAX_FRAME_BYTES
            with pytest.raises(websockets.ConnectionClosed):
                await terminal.recv()


async def test_a_proxy_of_the_environment_gets_no_pass(monkeypatch: pytest.MonkeyPatch) -> None:
    async with _server(_answer(502, {})) as (proxy, seen):
        for name in ("http_proxy", "https_proxy", "all_proxy", "ws_proxy", "HTTP_PROXY", "ALL_PROXY"):
            monkeypatch.setenv(name, f"http://{proxy}")
        monkeypatch.delenv("no_proxy", raising=False)
        monkeypatch.delenv("NO_PROXY", raising=False)
        async with _client(_answer(body={"known": True})) as (client, asked):
            assert await client.is_known(VISITOR)
            with pytest.raises(NoAnswerError):
                async with client.terminal(VISITOR, "s"):
                    pass
            assert asked[1].startswith("GET /ws/browser/s/term HTTP/1.1\r\n")
            assert _claims(asked[1], client.url)["sid"] == "s"
        assert seen == []


# --- the certificate -----------------------------------------------------------------


def _certificate(directory: Path) -> ssl.SSLContext:
    """A server with a certificate of a private authority, which is ``ca.pem``."""
    now = dt.datetime.now(dt.UTC)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "a private authority")])
    key = ec.generate_private_key(ec.SECP256R1())
    certificate = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - dt.timedelta(days=1))
        .not_valid_after(now + dt.timedelta(days=1))
        .add_extension(x509.SubjectAlternativeName([x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]), critical=False)
        .add_extension(x509.BasicConstraints(ca=True, path_length=None), critical=True)
        .sign(key, SHA256())
    )
    (directory / "ca.pem").write_bytes(certificate.public_bytes(Encoding.PEM))
    pem = key.private_bytes(Encoding.PEM, PrivateFormat.PKCS8, NoEncryption())
    (directory / "server.pem").write_bytes(pem + certificate.public_bytes(Encoding.PEM))
    context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    context.load_cert_chain(directory / "server.pem")
    return context


async def test_the_certificate_is_checked_at_every_door(tmp_path: Path) -> None:
    async with _server(_answer(body={"known": True}), tls=_certificate(tmp_path)) as (address, asked):
        stranger = ServerClient(f"https://{address}", "office", KEY)
        with pytest.raises(NoAnswerError):
            await stranger.is_known(VISITOR)
        with pytest.raises(NoAnswerError):
            async with stranger.terminal(VISITOR, "s"):
                pass
        assert asked == []
        friend = ServerClient(f"https://{address}", "office", KEY, ca_file=tmp_path / "ca.pem")
        assert await friend.is_known(VISITOR)
        with pytest.raises(NoAnswerError):
            async with friend.terminal(VISITOR, "s"):
                pass
        assert len(asked) == 2
