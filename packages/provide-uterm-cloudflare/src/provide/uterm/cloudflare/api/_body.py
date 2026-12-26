#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Reading a request's JSON body, and what may stand in its fields.

A body of the wrong type is the caller's mistake, so it is answered with a 4xx
that says what is wrong with it, and nothing of it is stored. So is one that is
too long, and it is not read to its end.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from collections.abc import Callable

NOT_AN_OBJECT = "request body must be a JSON object"
NAMES_A_TENANT = "tenant_id is server-assigned and cannot be supplied"


#: The most of a body that is read, in bytes, whatever it says of its length. What every server has.
MAX_BODY_BYTES = 2 * 1024 * 1024
TOO_LONG = "request body too large"


class BodyTooLongError(Exception):
    """There is more of a body than is read. The answer is a 413."""


def _is_no_json(constant: str) -> Any:
    raise ValueError(f"{constant} is no JSON")


def _parsed(text: str) -> Any:
    # Python would read NaN and Infinity, which are not JSON.
    return loads(text, parse_constant=_is_no_json)


async def read_text(request: Any) -> str:
    """The body of *request*. Raises ``BodyTooLongError`` when there is more than ``MAX_BODY_BYTES``."""
    stream = getattr(request, "body", None)
    if stream is None:
        # Of a request without one that is nothing.
        return str(await request.text())
    body = bytearray()
    reader = stream.getReader()
    while not (part := await reader.read()).done:
        body += part.value.to_py()
        if len(body) > MAX_BODY_BYTES:
            await reader.cancel()
            raise BodyTooLongError
    return body.decode("utf-8", "replace")


async def read_json(request: object) -> Any:
    """The parsed body of *request*. Raises ``ValueError`` when it is not JSON, and ``BodyTooLongError``."""
    return _parsed(await read_text(request))


async def read_json_or_default(request: object) -> Any:
    """The parsed body of *request*, an empty object when there is none, and ``None`` when it is not JSON.

    One that is broken was to say something, so it is not taken for none. Raises
    ``BodyTooLongError``.
    """
    try:
        text = await read_text(request)
        return _parsed(text) if text.strip() else {}
    except BodyTooLongError:
        raise
    except Exception:
        return None


def _is_port(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and 0 <= value <= 65535


def _is_string_list(value: object) -> bool:
    return isinstance(value, list) and all(isinstance(item, str) for item in value)


_KINDS: dict[str, tuple[Callable[[object], bool], str]] = {
    "string": (lambda value: isinstance(value, str), "a string"),
    "strings": (_is_string_list, "a list of strings"),
    "port": (_is_port, "a port number"),
    "flag": (lambda value: isinstance(value, bool), "true or false"),
}


def body_problem(body: object, fields: dict[str, str]) -> str | None:
    """What is wrong with *body*, whose *fields* have the named kinds, or ``None``.

    A field that is absent or null has no wrong type: it gets its default. Whose
    something is, the server says, by who makes it.
    """
    if not isinstance(body, dict):
        return NOT_AN_OBJECT
    if "tenant_id" in body:
        return NAMES_A_TENANT
    for name, kind in fields.items():
        fits, wanted = _KINDS[kind]
        value = body.get(name)
        if value is not None and not fits(value):
            return f"{name} must be {wanted}"
    return None
