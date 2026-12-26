#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import re
import sqlite3
from pathlib import Path
from urllib.parse import unquote, urlparse

import aiosqlite

from provide.uterm.file_io import keep_to_owner

# sqlite:///C:/Users/... yields urlparse path "/C:/Users/..." — a leading "/"
# before a Windows drive letter, which Path() treats as a literal (invalid)
# folder segment rather than a drive-anchored path. The lookahead (rather than
# consuming the separator) also matches a bare drive with no trailing segment
# ("sqlite:///C:" -> path "/C:"), not just "/C:/...".
_WINDOWS_DRIVE_PATH_RE = re.compile(r"^/[A-Za-z]:(?=[/\\]|$)")

# sqlite://C:/Users/... (2 slashes, missing the 3rd) puts the drive letter in
# netloc instead of path ("C:", "/Users/...") -- a malformed-but-common typo
# of the 3-slash form, not a real host, so it's special-cased ahead of the
# general netloc handling below.
_DRIVE_LETTER_NETLOC_RE = re.compile(r"^[A-Za-z]:$")


_UNSUPPORTED_HOST = "sqlite URL has an unsupported host component (use the 3-slash form, e.g. sqlite:///path/to/db)"


class SqliteConnectionError(RuntimeError):
    """Raised when a SQLite control-plane connection cannot be initialized."""


def _names_a_scheme(value: str) -> bool:
    """Whether *value* starts like a ``scheme://`` URL.

    One letter is a Windows drive, and with a separator before the colon it is
    a path.
    """
    scheme, separator, _ = value.partition("://")
    return bool(separator) and len(scheme) != 1 and "/" not in scheme and "\\" not in scheme


def resolve_database_path(database_url: str) -> str:
    """Resolve a SQLite database URL or filesystem path to a connectable path.

    Any other ``scheme://`` URL is refused: taken for a path, it made
    directories named after its parts and an empty database in them. No error
    quotes the URL, which may carry a password.
    """
    if database_url in {":memory:", "file::memory:"}:
        return ":memory:"
    if database_url.partition(":")[0].lower() not in {"sqlite", "sqlite+aiosqlite"}:
        if _names_a_scheme(database_url):
            raise SqliteConnectionError(
                "the database URL is of no kind the sqlite backend opens "
                "(use a path or the 3-slash form, e.g. sqlite:///path/to/db)"
            )
        return database_url
    try:
        parsed = urlparse(database_url)
    except ValueError:
        # Not chained: urllib quotes the host it refuses.
        raise SqliteConnectionError(_UNSUPPORTED_HOST) from None
    path = unquote(parsed.path)
    # netloc handling comes first: an empty *path* alone doesn't mean
    # ":memory:" when there's also a netloc to account for (e.g. the bare
    # 2-slash drive root "sqlite://C:" has path="", not the memory form).
    if parsed.netloc == ":memory:":
        return ":memory:"
    if _DRIVE_LETTER_NETLOC_RE.match(parsed.netloc):
        return f"{parsed.netloc}{path}"
    if parsed.netloc:
        # No other host component is meaningful for a local sqlite file
        # (sqlite has no network/remote-host concept) -- error rather than
        # guess how to combine it with a path. A prior attempt returned
        # "//{netloc}{path}", which silently produced a UNC-shaped string
        # that then crashed connect_sqlite's Path(...).mkdir() with
        # WinError 53 instead of failing here with a clear reason.
        raise SqliteConnectionError(_UNSUPPORTED_HOST)
    if path in {"", "/:memory:", ":memory:"}:
        return ":memory:"
    if _WINDOWS_DRIVE_PATH_RE.match(path):
        path = path[1:]
    return path


async def connect_sqlite(database_url: str, *, busy_timeout_ms: int = 5_000, wal: bool = True) -> aiosqlite.Connection:
    """Open a SQLite connection with the baseline bootstrap pragmas applied.

    The database holds tokens, so its files are for their owner alone. SQLite
    gives those it makes beside it the mode that the database has.
    """
    database_path = resolve_database_path(database_url)
    if database_path != ":memory:":
        path = Path(database_path).expanduser()
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists():
            path.touch(0o600)
        for each in (path, Path(f"{path}-wal"), Path(f"{path}-shm")):
            keep_to_owner(each)
        database_path = str(path)
    conn = await aiosqlite.connect(database_path)
    try:
        conn.row_factory = sqlite3.Row
        await conn.execute(f"PRAGMA busy_timeout={int(busy_timeout_ms)}")
        if wal and database_path != ":memory:":
            await conn.execute("PRAGMA journal_mode=WAL")
        await conn.commit()
        return conn
    except Exception as exc:
        await conn.close()
        raise SqliteConnectionError(f"failed to initialize sqlite control-plane connection: {exc}") from exc
