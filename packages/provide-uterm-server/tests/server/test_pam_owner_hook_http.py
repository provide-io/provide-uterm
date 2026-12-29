#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What the capture-owner hook is sent, what it may answer, and why an answer is refused."""

from __future__ import annotations

import base64
import binascii
import hashlib
import json
import struct
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, Mock

import httpx2
import pytest

from provide.uterm.server import _http, pam_owner_hook
from provide.uterm.server.egress import EgressBlockedError
from provide.uterm.server.pam_owner_hook import (
    HookAnswer,
    HookError,
    SshKey,
    _http_post,
    call_capture_owner_hook,
    fingerprint_ssh_keys,
    validate_hook_answer,
)
from provide.uterm.server.webhook_signing import build_webhook_signature

URL = "http://127.0.0.1/owner"
ROUTE: Any = object()


@pytest.fixture
def served(monkeypatch: pytest.MonkeyPatch) -> dict[str, Any]:
    """Answers the hook's requests with ``answer``, keeping what was asked."""
    seen: dict[str, Any] = {"answer": lambda _request: httpx2.Response(200)}

    def handle(request: httpx2.Request) -> httpx2.Response:
        seen["request"] = request
        response: httpx2.Response = seen["answer"](request)
        return response

    def client(**options: Any) -> httpx2.AsyncClient:
        seen["options"] = options
        return httpx2.AsyncClient(transport=httpx2.MockTransport(handle))

    monkeypatch.setattr(_http, "async_client", client)
    return seen


async def test_the_body_is_posted_as_signed_and_the_answer_returned(served: dict[str, Any]) -> None:
    served["answer"] = lambda _request: httpx2.Response(203, headers={"X-Uterm-Signature": "s"}, content=b"{}")

    status, headers, body = await _http_post(ROUTE, URL, {"X-Uterm-Nonce": "n"}, b"signed bytes", 1.5)

    assert (status, headers["x-uterm-signature"], body) == (203, "s", b"{}")
    assert served["options"] == {"timeout": 1.5, "route": ROUTE}
    request = served["request"]
    assert (request.method, str(request.url), request.content) == ("POST", URL, b"signed bytes")
    assert request.headers["x-uterm-nonce"] == "n"


@pytest.mark.parametrize(
    ("raised", "expected"), [(httpx2.ReadTimeout("slow"), TimeoutError), (httpx2.ConnectError("refused"), OSError)]
)
async def test_a_failure_is_one_the_caller_knows(
    served: dict[str, Any], raised: Exception, expected: type[Exception]
) -> None:
    def fail(_request: httpx2.Request) -> httpx2.Response:
        raise raised

    served["answer"] = fail
    with pytest.raises(expected) as failure:
        await _http_post(ROUTE, URL, {}, b"", 1.0)
    assert type(failure.value) is expected
    assert str(failure.value) == str(raised)
    assert failure.value.__cause__ is raised


KEY_TYPE = b"ssh-ed25519"
NAMED = struct.pack(">I", len(KEY_TYPE)) + KEY_TYPE
KEY = NAMED + bytes(36)


def _line(blob: bytes) -> str:
    return f"publickey ssh-ed25519 {base64.b64encode(blob).decode()}"


@pytest.mark.parametrize("blob", [KEY, NAMED, NAMED + b"x", NAMED + b"xy"])
def test_a_key_gets_the_fingerprint_openssh_gives_it(blob: bytes) -> None:
    digest = base64.b64encode(hashlib.sha256(blob).digest()).decode()
    assert fingerprint_ssh_keys([_line(blob)]) == [
        SshKey(key_type="ssh-ed25519", fingerprint=f"SHA256:{digest.rstrip('=')}")
    ]


@pytest.mark.parametrize("padding", ["=", "=="])
def test_needless_padding_is_rejected_on_every_python_version(padding: str) -> None:
    assert fingerprint_ssh_keys([_line(KEY) + padding]) == []


def test_a_decoding_failure_does_not_discard_the_next_key(monkeypatch: pytest.MonkeyPatch) -> None:
    expected = fingerprint_ssh_keys([_line(KEY)])
    monkeypatch.setattr(base64, "b64decode", Mock(side_effect=[binascii.Error(), KEY]))
    assert fingerprint_ssh_keys([_line(NAMED), _line(KEY)]) == expected


def test_public_key_decoding_remains_strict(monkeypatch: pytest.MonkeyPatch) -> None:
    # Python versions differ on which extra padding strict mode rejects.
    decode = Mock(wraps=base64.b64decode)
    monkeypatch.setattr(base64, "b64decode", decode)
    assert fingerprint_ssh_keys([_line(KEY)])
    decode.assert_called_once_with(base64.b64encode(KEY).decode(), validate=True)


@pytest.mark.parametrize("size", [0, 1, 256, 257])
def test_embedded_key_type_length_limit(size: int) -> None:
    blob = struct.pack(">I", size) + b"x" * size
    assert pam_owner_hook._extract_key_type(blob) == ("x" * size if size <= 256 else None)


@pytest.mark.parametrize("blob", [b"\xff" * 4, struct.pack(">I", 2) + "é".encode(), NAMED[:-1]])
def test_unsigned_length_and_ascii_are_required(blob: bytes) -> None:
    assert pam_owner_hook._extract_key_type(blob) is None


@pytest.mark.parametrize(
    "line",
    [
        "publickey ssh-ed25519",
        "publickey ssh-ed25519 AAAAA",  # not a whole number of base64 groups
        _line(b""),
        _line(b"abc"),  # no room for the length
        _line(bytes(3)),
        _line(NAMED[:-1]),  # a key type that is cut short
        _line(NAMED[:-1]).replace("ed25519", "ed2551"),  # however the line names it
        _line(struct.pack(">I", 2) + b"\xff\xfe"),  # and one that is not text
        _line(struct.pack(">I", 7) + b"ssh-rsa"),
    ],
)
def test_a_key_that_cannot_be_read_is_dropped_and_the_next_one_kept(line: str) -> None:
    assert [key.key_type for key in fingerprint_ssh_keys([line, _line(KEY)])] == ["ssh-ed25519"]


@pytest.mark.parametrize(
    ("body", "reason"),
    [
        (b"{", "body_unparseable"),
        (b"\xff", "body_unparseable"),
        (b"[]", "body_not_object"),
        (b"{}", "nonce_mismatch"),
        (b'{"nonce": "other"}', "nonce_mismatch"),
        (b'{"nonce": 1}', "nonce_mismatch"),
        (b'{"nonce": "n", "owner": 1}', "owner_not_string"),
        (b'{"nonce": "n", "owner": "share:x"}', "owner_share_prefix"),
        (b'{"nonce": "n", "owner": "a b"}', "owner_pattern"),
        (b'{"nonce": "n", "visibility": 1}', "visibility_not_string"),
        (b'{"nonce": "n", "visibility": "public"}', "visibility_public"),
        (b'{"nonce": "n", "visibility": "all"}', "visibility_invalid"),
    ],
)
def test_an_answer_that_is_refused_says_why(body: bytes, reason: str) -> None:
    with pytest.raises(HookError) as refused:
        validate_hook_answer(body, "n")
    assert (refused.value.reason, str(refused.value)) == (reason, reason)


SECRET = "s" * 32
NOW = 1_000_000.0
CONFIG: Any = SimpleNamespace(
    capture_owner_hook_url=URL, capture_owner_hook_secret=SECRET, capture_owner_hook_timeout_s=1.25
)


class _Hook:
    """An owner hook that answers as told, and what it was asked."""

    def __init__(self) -> None:
        self.asked: tuple[Any, ...] = ()
        self.status = 200
        self.signed_at = str(int(NOW))
        self.names = ("X-Uterm-Signature", "X-Uterm-Timestamp")
        self.fails: Exception | None = None

    async def __call__(self, *asked: Any) -> tuple[int, dict[str, str], bytes]:
        self.asked = asked
        if self.fails is not None:
            raise self.fails
        nonce = asked[1]["X-Uterm-Nonce"]
        body = json.dumps({"nonce": nonce, "owner": "alice", "visibility": "private"}).encode()
        signature = build_webhook_signature(SECRET, body, self.signed_at)
        return self.status, dict(zip(self.names, (signature, self.signed_at), strict=True)), body


async def _call(hook: Any, config: Any = CONFIG, **options: Any) -> HookAnswer:
    login: dict[str, Any] = {
        "session_id": "s1",
        "username": "al\u00edce",
        "tty": "pts/3",
        "pid": 42,
        "start_ticks": 777,
        "ssh_keys": [SshKey("ssh-ed25519", "SHA256:x")],
    }
    return await call_capture_owner_hook(config, **login, http_post=hook, clock=lambda: NOW, **options)


@pytest.mark.parametrize("options", [{}, {"adopted": True}])
async def test_the_hook_is_asked_about_the_login(options: dict[str, Any]) -> None:
    hook = _Hook()
    assert await _call(hook, **options) == HookAnswer(owner="alice", visibility="private")

    url, headers, body, timeout_s = hook.asked
    assert (url, timeout_s) == (URL, 1.25)
    nonce = headers["X-Uterm-Nonce"]
    assert len(base64.urlsafe_b64decode(nonce + "==")) == 16
    assert headers == {
        "Content-Type": "application/json",
        "X-Uterm-Timestamp": "1000000",
        "X-Uterm-Signature": build_webhook_signature(SECRET, body, "1000000"),
        "X-Uterm-Nonce": nonce,
    }
    adopted = "true" if options else "false"
    assert body.decode() == (
        f'{{"version":1,"action":"capture_owner","nonce":"{nonce}","session_id":"s1",'
        '"login":{"username":"al\\u00edce","tty":"pts/3","pid":42,"start_ticks":777},'
        '"ssh_keys":[{"key_type":"ssh-ed25519","fingerprint":"SHA256:x"}],'
        f'"adopted":{adopted}}}'
    )


@pytest.mark.parametrize(
    "names",
    [
        ("x-uterm-signature", "x-uterm-timestamp"),
        ("X-Uterm-Signature", "X-Uterm-Timestamp"),
        ("X-UTERM-SIGNATURE", "X-UTERM-TIMESTAMP"),
    ],
)
async def test_the_signature_headers_may_have_any_case(names: tuple[str, str]) -> None:
    hook = _Hook()
    hook.names = names
    assert (await _call(hook)).owner == "alice"


@pytest.mark.parametrize(("age", "accepted"), [(300, True), (301, False), (-300, True), (-301, False)])
async def test_an_answer_is_good_for_five_minutes(age: int, accepted: bool) -> None:
    hook = _Hook()
    hook.signed_at = str(int(NOW) - age)
    if accepted:
        assert (await _call(hook)).owner == "alice"
    else:
        with pytest.raises(HookError, match="^signature_invalid$"):
            await _call(hook)


@pytest.mark.parametrize(
    ("changed", "reason"),
    [
        ({"fails": TimeoutError()}, "timeout"),
        ({"fails": ConnectionRefusedError()}, "connection_refused"),
        ({"status": 201}, "status_201"),
        ({"names": ("X-Other", "X-Uterm-Timestamp")}, "signature_invalid"),
        ({"names": ("X-Uterm-Signature", "X-Other")}, "signature_invalid"),
    ],
)
async def test_a_call_that_fails_says_why(changed: dict[str, Any], reason: str) -> None:
    hook = _Hook()
    vars(hook).update(changed)
    with pytest.raises(HookError) as failed:
        await _call(hook)
    assert failed.value.reason == reason


@pytest.mark.parametrize("missing", ["capture_owner_hook_url", "capture_owner_hook_secret"])
async def test_a_hook_without_a_url_or_a_secret_is_not_called(missing: str) -> None:
    hook = _Hook()
    with pytest.raises(HookError, match="^not_configured$"):
        await _call(hook, SimpleNamespace(**{**vars(CONFIG), missing: None}))
    assert hook.asked == ()


async def test_the_egress_guard_chooses_where_the_request_goes(monkeypatch: pytest.MonkeyPatch) -> None:
    guard = AsyncMock(return_value=ROUTE)
    monkeypatch.setattr(pam_owner_hook, "assert_webhook_target_allowed", guard)
    hook = _Hook()

    async def post(route: Any, *asked: Any) -> tuple[int, dict[str, str], bytes]:
        assert route is ROUTE
        return await hook(*asked)

    monkeypatch.setattr(pam_owner_hook, "_http_post", post)
    assert (await _call(None, egress_proxy_url="http://proxy.example:3128")).owner == "alice"
    guard.assert_awaited_once_with(URL, egress_proxy_url="http://proxy.example:3128")

    assert hook.asked[0] == URL
    hook.asked = ()
    guard.side_effect = EgressBlockedError("metadata")
    with pytest.raises(HookError, match="^egress_blocked$"):
        await _call(None)
    assert hook.asked == ()


async def test_an_answer_the_client_cannot_read_is_refused() -> None:
    post = AsyncMock(side_effect=ValueError("not HTTP"))
    with pytest.raises(HookError) as refused:
        await _call(post)
    assert refused.value.reason == "body_unparseable"
