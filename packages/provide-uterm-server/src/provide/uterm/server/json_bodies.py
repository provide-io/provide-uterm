#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The JSON of a request's body: how deep it may nest, and how a route reads it that does so itself."""

from __future__ import annotations

import codecs
import json
from email.message import Message
from typing import TYPE_CHECKING, Any

from fastapi import HTTPException

from provide.uterm.json_nesting import MAX_NESTING, NestingCount

if TYPE_CHECKING:
    from collections.abc import Callable

    from fastapi import Request

# No JSON text has this character, in a string or outside of one.
_MALFORMED = b"\x01"


class NoJsonObjectError(HTTPException):
    """A body that is no JSON object, or is not called JSON. A route may have words of its own for it."""

    def __init__(self) -> None:
        super().__init__(status_code=422, detail="request body must be a JSON object")


def _is_called_json(content_type: str) -> bool:
    """Whether the framework would read a body of this type as JSON.

    A page elsewhere can have a browser send a form or plain text without asking,
    so a route that took these for JSON would do what that page says.
    """
    message = Message()
    message["content-type"] = content_type
    subtype = message.get_content_subtype()
    return message.get_content_maintype() == "application" and (subtype == "json" or subtype.endswith("+json"))


def json_in(request: Request, body: bytes, read: Callable[[bytes], Any] = json.loads) -> Any:
    """The JSON that *read* finds in *body*, which *request* sent, as a route with a declared body gets it."""
    if not _is_called_json(request.headers.get("content-type", "")):
        raise NoJsonObjectError
    try:
        return read(body)
    except UnicodeDecodeError:
        raise HTTPException(status_code=400, detail="There was an error parsing the body") from None
    except ValueError:
        raise NoJsonObjectError from None


async def json_object(request: Request) -> dict[str, Any]:
    """The JSON object a request carries, for a route that has something to judge before it reads the body."""
    value = json_in(request, await request.body())
    if not isinstance(value, dict):
        raise NoJsonObjectError
    return value


class JsonBodyNesting:
    """Cuts off a request's body where it nests deeper than ``MAX_NESTING``.

    What is left is malformed, so that every route answers as it does to any
    other malformed body. ASGI middleware and not a check in the routes, which
    read their bodies in several ways, and which nobody adds one to unchecked.
    The body goes through as it comes; none of it is kept here.
    """

    def __init__(self, app: Any) -> None:
        self._app = app

    async def __call__(self, scope: Any, receive: Any, send: Any) -> None:
        if scope["type"] != "http":
            await self._app(scope, receive, send)
            return
        body = _Body()

        async def receive_checked() -> Any:
            message = await receive()
            if message["type"] == "http.request":
                message = {**message, "body": body.checked(message.get("body", b""))}
            return message

        await self._app(scope, receive_checked, send)


class _Body:
    """The body of one request, as it comes in."""

    _begin = b""
    _decoder: codecs.IncrementalDecoder | None = None
    _refused = False

    def __init__(self) -> None:
        self._count = NestingCount(MAX_NESTING)

    def checked(self, piece: bytes) -> bytes:
        """The next *piece* as the route gets it."""
        if self._refused:
            return b""
        if self._decoder is None:
            # As json.loads tells the encoding: by the first four bytes.
            self._begin += piece
            if len(self._begin) < 4:
                return piece
            # What is no text is left to the route, which cannot decode it either.
            self._decoder = codecs.getincrementaldecoder(json.detect_encoding(self._begin))("ignore")
            text = self._decoder.decode(self._begin)
        else:
            text = self._decoder.decode(piece)
        self._refused = self._count.exceeded_by(text)
        return _MALFORMED if self._refused else piece
