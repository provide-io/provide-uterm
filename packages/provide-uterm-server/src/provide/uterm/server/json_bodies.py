#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Checks how deep the JSON of a request's body nests before any route parses it."""

from __future__ import annotations

import codecs
import json
from typing import Any

from provide.uterm.json_nesting import MAX_NESTING, NestingCount

# No JSON text has this character, in a string or outside of one.
_MALFORMED = b"\x01"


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
                last = not message.get("more_body", False)
                message = {**message, "body": body.checked(message.get("body", b""), last=last)}
            return message

        await self._app(scope, receive_checked, send)


class _Body:
    """The body of one request, as it comes in."""

    def __init__(self) -> None:
        self._count = NestingCount(MAX_NESTING)
        self._begin = b""
        self._decoder: codecs.IncrementalDecoder | None = None
        self._refused = False

    def checked(self, piece: bytes, *, last: bool) -> bytes:
        """The next *piece* as the route gets it."""
        if self._refused:
            return b""
        if self._decoder is None:
            # As json.loads tells the encoding: by the first four bytes.
            self._begin += piece
            if len(self._begin) < 4 and not last:
                return piece
            encoding = json.detect_encoding(self._begin)
            self._decoder = codecs.getincrementaldecoder(encoding)("surrogatepass")
            text = self._decode(self._decoder, self._begin)
        else:
            text = self._decode(self._decoder, piece)
        self._refused = self._count.exceeded_by(text)
        return _MALFORMED if self._refused else piece

    @staticmethod
    def _decode(decoder: codecs.IncrementalDecoder, piece: bytes) -> str:
        try:
            return decoder.decode(piece)
        except UnicodeDecodeError:
            # Then the route cannot decode the body either, and parses none of it.
            return ""
