#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every place that takes JSON from outside checks how deep it nests before parsing it."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest
from fastapi import HTTPException, Request

from provide.uterm.server.json_bodies import JsonBodyNesting, NoJsonObjectError, json_in

if TYPE_CHECKING:
    from collections.abc import Iterator

_GENERATOR = Path(__file__).parents[3] / "provide-uterm-ts/testdata/gen_jsonnesting_golden.py"
_CORPUS = json.loads(_GENERATOR.with_name("jsonnesting_golden.json").read_text(encoding="utf-8"))


@pytest.fixture(scope="module")
def doors(tmp_path_factory: pytest.TempPathFactory) -> Iterator[dict[str, Any]]:
    """What the corpus was made with: a function for every door that says what it answers to a text."""
    spec = importlib.util.spec_from_file_location("gen_jsonnesting_golden", _GENERATOR)
    assert spec is not None
    assert spec.loader is not None
    generator = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(generator)
    with pytest.MonkeyPatch.context() as patch:
        patch.setenv("HOME", str(tmp_path_factory.mktemp("home")))
        yield {name: door for name, door, *_ in generator.DOORS}


@pytest.mark.parametrize("row", _CORPUS["doors"], ids=lambda row: f"{row['door']}-{row['depth']}")
def test_a_door_answers_what_the_corpus_says(doors: dict[str, Any], row: dict[str, Any]) -> None:
    text = row["before"] + "[" * row["lists"] + "]" * row["lists"] + row["after"]
    assert doors[row["door"]](text) == row["result"]


@pytest.mark.parametrize("row", [row for row in _CORPUS["doors"] if row["lists"] == 5000], ids=lambda row: row["door"])
def test_however_deep_it_is_the_answer_is_the_same(doors: dict[str, Any], row: dict[str, Any]) -> None:
    levels = 200_000
    assert doors[row["door"]](row["before"] + "[" * levels + "]" * levels + row["after"]) == row["result"]


# -- The body of a request -----------------------------------------------------


async def _through(pieces: list[bytes], scope_type: str = "http") -> bytes:
    """What the route gets when a body comes in *pieces*."""
    messages = [
        {"type": "http.request", "body": piece, "more_body": number < len(pieces)}
        for number, piece in enumerate(pieces, start=1)
    ]
    messages.append({"type": "http.disconnect"})
    got = []

    async def app(_scope: Any, receive: Any, _send: Any) -> None:
        for _ in messages:
            got.append(await receive())

    async def receive() -> Any:
        return messages[len(got)]

    async def send(_message: Any) -> None: ...

    await JsonBodyNesting(app)({"type": scope_type}, receive, send)
    assert [message["type"] for message in got] == [message["type"] for message in messages]
    assert [message.get("more_body") for message in got] == [message.get("more_body") for message in messages]
    return b"".join(message.get("body", b"") for message in got)


def _in_pieces(body: bytes, size: int) -> list[bytes]:
    return [body[at : at + size] for at in range(0, len(body), size)] or [b""]


@pytest.mark.parametrize("size", [1, 3, 5, 10_000])
@pytest.mark.parametrize("encoding", ["utf-8", "utf-8-sig", "utf-16", "utf-32-le"])
async def test_a_body_is_cut_off_where_it_is_too_deep(encoding: str, size: int) -> None:
    text = '{"\U0001f600[\\"":' + "[" * 63 + "]" * 63 + "}"
    body = text.encode(encoding)
    assert await _through(_in_pieces(body, size)) == body
    deeper = text.replace("[]", "[[]]").encode(encoding)
    cut = await _through(_in_pieces(deeper, size))
    assert deeper.startswith(cut.removesuffix(b"\x01"))
    assert cut.endswith(b"\x01")
    with pytest.raises(ValueError, match=r"."):
        json.loads(cut)


@pytest.mark.parametrize("body", [b"", b"x", b"\xff\xfe\xfd" * 9, b"[" * 64 + b"\xff", b'"' + b"[" * 99])
@pytest.mark.parametrize("size", [1, 10_000])
async def test_any_other_body_goes_through_as_it_is(body: bytes, size: int) -> None:
    assert await _through(_in_pieces(body, size)) == body


async def test_only_the_body_of_a_request_is_read() -> None:
    assert await _through([b"[" * 65], scope_type="lifespan") == b"[" * 65


async def test_what_is_no_request_is_passed_on_with_all_it_came_with() -> None:
    given = ({"type": "websocket"}, object(), object())
    got: list[Any] = []

    async def app(*args: Any) -> None:
        got.extend(args)

    await JsonBodyNesting(app)(*given)
    assert all(one is other for one, other in zip(got, given, strict=True))


async def test_a_message_without_a_body_has_an_empty_one() -> None:
    """The body is optional in an ASGI message, and in every one of a request."""
    messages: list[Any] = [
        {"type": "http.request", "more_body": True},
        {"type": "http.request", "body": b"[" * 64, "more_body": True},
        {"type": "http.request"},
    ]
    got: list[bytes] = []

    async def app(_scope: Any, receive: Any, _send: Any) -> None:
        for _ in range(len(messages)):
            got.append((await receive())["body"])

    async def receive() -> Any:
        return messages[len(got)]

    async def send(_message: Any) -> None: ...

    await JsonBodyNesting(app)({"type": "http"}, receive, send)
    assert got == [b"", b"[" * 64, b""]


@pytest.mark.parametrize("encoding", ["utf-8", "utf-16", "utf-32"])
async def test_half_a_surrogate_pair_is_not_counted(encoding: str) -> None:
    """json.loads takes one, so the count must go on past it."""
    body = ('["' + "\ud800" + '",' + "[" * 63).encode(encoding, "surrogatepass")
    assert await _through([body]) == body
    assert await _through([body + "[".encode(encoding + "-le" if encoding != "utf-8" else encoding)]) == b"\x01"


def _request(content_type: bytes | None) -> Request:
    headers = [] if content_type is None else [(b"content-type", content_type)]
    return Request({"type": "http", "headers": headers})


def test_vendor_json_with_a_charset_is_read_as_json() -> None:
    assert json_in(_request(b"application/vnd.example+json; charset=utf-8"), b'{"n":7}') == {"n": 7}


@pytest.mark.parametrize("content_type", [None, b"text/json", b"application/xml"])
def test_a_non_json_media_type_has_a_consistent_error(content_type: bytes | None) -> None:
    with pytest.raises(NoJsonObjectError) as error:
        json_in(_request(content_type), b"{}")
    assert error.value.status_code == 422
    assert error.value.detail == "request body must be a JSON object"


def test_a_decoding_error_reports_a_bad_request() -> None:
    with pytest.raises(HTTPException) as error:
        json_in(_request(b"application/json"), b'"\xff"')
    assert error.value.status_code == 400
    assert error.value.detail == "There was an error parsing the body"
