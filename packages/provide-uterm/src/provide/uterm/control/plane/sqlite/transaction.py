#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

from typing import TYPE_CHECKING

from provide.uterm.control.plane.transaction import Transaction

if TYPE_CHECKING:
    from collections.abc import Awaitable, Callable

    import aiosqlite


class SqliteTransaction(Transaction):
    def __init__(self, conn: aiosqlite.Connection, on_close: Callable[[], Awaitable[None]] | None = None) -> None:
        self._conn = conn
        self._on_close = on_close
        self._closed = False

    @property
    def conn(self) -> aiosqlite.Connection:
        return self._conn

    async def commit(self) -> None:
        if not self._closed:
            try:
                await self._conn.commit()
            finally:
                self._closed = True
                if self._on_close is not None:
                    await self._on_close()

    async def rollback(self) -> None:
        if not self._closed:
            try:
                await self._conn.rollback()
            finally:
                self._closed = True
                if self._on_close is not None:
                    await self._on_close()
