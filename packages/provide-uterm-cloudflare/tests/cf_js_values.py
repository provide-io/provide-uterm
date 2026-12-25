#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Values as the edge hands them to Python, for every double of this suite."""

from __future__ import annotations

import sqlite3
from collections.abc import Callable
from types import SimpleNamespace
from typing import Any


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


def to_js(value: object) -> JsArray:
    assert isinstance(value, list), "only lists are converted without a dict_converter"
    return JsArray(value)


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
