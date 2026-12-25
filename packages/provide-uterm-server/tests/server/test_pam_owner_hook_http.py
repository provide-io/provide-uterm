#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The capture-owner hook's own HTTP client, and the last ways a key is dropped."""

from __future__ import annotations

import base64
import struct
from typing import Any

import httpx2
import pytest

from provide.uterm.server import _http
from provide.uterm.server.pam_owner_hook import HookError, _http_post, fingerprint_ssh_keys, validate_hook_answer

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


@pytest.mark.parametrize(
    "blob",
    [
        "AAAAA",  # not a whole number of base64 groups
        base64.b64encode(b"abc").decode(),  # no room for the length
        base64.b64encode(struct.pack(">I", 2) + b"\xff\xfe").decode(),  # a key type that is not text
    ],
)
def test_a_key_that_cannot_be_read_is_dropped(blob: str) -> None:
    assert fingerprint_ssh_keys([f"publickey ssh-ed25519 {blob}"]) == []


def test_a_visibility_that_is_not_text_is_refused() -> None:
    with pytest.raises(HookError, match="visibility_not_string"):
        validate_hook_answer(b'{"nonce": "n", "owner": "alice", "visibility": 1}', "n")
