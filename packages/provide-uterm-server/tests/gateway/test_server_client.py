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

import jwt
import pytest
from cryptography import x509
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.hashes import SHA256
from cryptography.hazmat.primitives.serialization import Encoding, NoEncryption, PrivateFormat
from cryptography.x509.oid import NameOID

from provide.uterm.gateway import server_client
from provide.uterm.gateway.server_client import NoAnswerError, NotLetInError, Person, ServerClient, Session, Visitor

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
async def _server(answer: bytes, *, tls: ssl.SSLContext | None = None) -> AsyncGenerator[tuple[str, list[str]]]:
    """Answers every request with *answer*, and keeps what it was asked."""
    asked: list[str] = []

    async def serve(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        asked.append((await reader.readuntil(b"\r\n\r\n")).decode())
        writer.write(answer)
        await writer.drain()
        if not answer.endswith(b"..."):
            writer.close()

    server = await asyncio.start_server(serve, "127.0.0.1", 0, ssl=tls)
    try:
        yield f"127.0.0.1:{server.sockets[0].getsockname()[1]}", asked
    finally:
        server.close()


@asynccontextmanager
async def _client(answer: bytes, **settings: Any) -> AsyncGenerator[tuple[ServerClient, list[str]]]:
    async with _server(answer) as (address, asked):
        client = ServerClient(f"http://{address}", "office", KEY, **settings)
        try:
            yield client, asked
        finally:
            await client.aclose()


def _claims(request: str, audience: str) -> dict[str, Any]:
    [header] = [line for line in request.split("\r\n") if line.lower().startswith("authorization:")]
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
    "url", ["http://uterm.example.com", "ftp://127.0.0.1", "", "https://a@b.example", "https://h/?x"]
)
def test_a_pass_goes_to_no_unsafe_address(url: str) -> None:
    with pytest.raises(ValueError, match=r"\S"):
        ServerClient(url, "office", KEY)


@pytest.mark.parametrize("gateway_id", ["", "Office", "-x", "a" * 64])
def test_an_id_that_no_server_takes_is_refused(gateway_id: str) -> None:
    with pytest.raises(ValueError, match="a gateway's id is"):
        ServerClient("https://uterm.example.com", gateway_id, KEY)


def test_the_page_for_keys_is_below_the_address_of_the_server() -> None:
    client = ServerClient("https://Uterm.example.com:443/base/", "office", KEY)
    assert client.url == "https://uterm.example.com/base"
    assert client.keys_page == "https://uterm.example.com/base/app/ssh-keys"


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
    async with _client(answer) as (client, asked):
        with pytest.raises(NoAnswerError):
            await client.is_known(VISITOR)
        with pytest.raises(NoAnswerError):
            await client.person(VISITOR)
        with pytest.raises(NoAnswerError):
            async with client.terminal(VISITOR, "s"):
                pass
        # No redirect was followed.
        assert len(asked) == 3


async def test_a_server_that_is_not_there_gives_no_answer() -> None:
    async with _server(b"") as (address, _asked):
        pass
    client = ServerClient(f"http://{address}", "office", KEY)
    with pytest.raises(NoAnswerError):
        await client.is_known(VISITOR)
    with pytest.raises(NoAnswerError):
        async with client.terminal(VISITOR, "s"):
            pass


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
