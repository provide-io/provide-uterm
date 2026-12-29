#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Values as the edge hands them to Python, for every double of this suite."""

from __future__ import annotations

import sqlite3
from collections.abc import Callable
from types import SimpleNamespace
from typing import Any, ClassVar


class JsNull:
    """JavaScript's ``null``, which Pyodide does not turn into ``None``."""

    def __bool__(self) -> bool:
        return False

    def __repr__(self) -> str:
        return "jsnull"


class JsRow:
    """A row of a Durable Object's database: an object with a property for each column."""

    def __init__(self, columns: list[str], values: tuple[Any, ...]) -> None:
        for column, value in zip(columns, values, strict=True):
            setattr(self, column, JsNull() if value is None else value)


def sql_exec(database: sqlite3.Connection) -> Callable[..., SimpleNamespace]:
    """``ctx.storage.sql.exec`` over a database of this machine."""

    def execute(statement: str, *bindings: Any) -> SimpleNamespace:
        cursor = database.execute(statement, bindings)
        columns = [column[0] for column in cursor.description or ()]
        rows = [JsRow(columns, values) for values in cursor.fetchall()]
        return SimpleNamespace(toArray=lambda: rows)

    return execute


class JsArray(list[Any]):
    """What ``to_js`` makes of a list."""


class JsProxy:
    """A function of Python in the hands of JavaScript, until it is destroyed."""

    alive: ClassVar[set[JsProxy]] = set()

    def __init__(self, function: Callable[..., Any]) -> None:
        self._function = function
        self.alive.add(self)

    def __call__(self, *args: Any) -> Any:
        assert self in self.alive, "called after it was destroyed"
        return self._function(*args)

    def destroy(self) -> None:
        self.alive.remove(self)


class JsObject:
    """``Object``, of which the Worker uses ``fromEntries`` only."""

    @staticmethod
    def fromEntries(entries: Any) -> SimpleNamespace:  # noqa: N802
        return SimpleNamespace(**dict(entries))


class JsBytes(bytes):
    """A ``Uint8Array``."""


def to_js(value: object, *, dict_converter: Callable[[Any], Any] | None = None) -> Any:
    if isinstance(value, dict):
        assert dict_converter is not None, "a dict without a converter becomes a Map"
        for part in value.values():
            assert isinstance(part, JsProxy), "a bare function is gone when the call that made it returns"
        return dict_converter(value.items())
    if isinstance(value, bytes):
        return JsBytes(value)
    assert isinstance(value, list), "only lists are converted without a dict_converter"
    return JsArray(value)


class JsTextEncoder:
    @classmethod
    def new(cls) -> JsTextEncoder:
        return cls()

    def encode(self, text: str) -> bytes:
        return text.encode()


class JsReadableStream:
    """``ReadableStream``: asks its source for the next piece when somebody reads."""

    _source: SimpleNamespace
    _open: bool

    @classmethod
    def new(cls, source: SimpleNamespace) -> JsReadableStream:
        made = cls()
        made._source = source
        made._open = True
        return made

    def read(self) -> bytes | None:
        """The next piece, or ``None`` at the end."""
        pieces: list[bytes] = []
        if self._open:
            self._source.pull(SimpleNamespace(enqueue=pieces.append, close=self._close))
        return pieces[0] if pieces else None

    def cancel(self) -> None:
        self._close()
        self._source.cancel("not wanted any more")

    def text(self) -> str:
        return b"".join(iter(self.read, None)).decode()

    def _close(self) -> None:
        self._open = False


class JsRequest:
    """``Request`` as Pyodide shows it: a class that takes ``new``, and JavaScript's values."""

    def __init__(self, *_args: Any) -> None:
        raise TypeError("Class constructor Request cannot be invoked without 'new'")

    @classmethod
    def new(cls, url: str, **options: Any) -> JsRequest:
        if not isinstance(options.get("headers", JsArray()), JsArray):
            raise TypeError("Failed to construct 'Headers'")
        made = cls.__new__(cls)
        made.url = url
        made.method = options.get("method", "GET")
        made.headers = dict(options.get("headers", ()))
        made._body = options.get("body", "")
        return made

    async def text(self) -> str:
        return str(self._body)

    url: str
    method: str
    headers: dict[str, str]
    _body: str
