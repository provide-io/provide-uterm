#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#

"""Keep this repository's own runs away from the operator's dev token.

A server built in ``dev_token`` mode -- the default -- writes a fresh JWT to
``~/.cache/uterm/dev_token``. Several test modules build one while they are
being IMPORTED, which is before any fixture runs, so a fixture that redirects
the path is always too late: collecting the server suite was enough to replace
the token of a server the developer had running.

So the redirect happens when the first conftest is imported, and in the entry
point of every script that starts a server. Loaded by file path (``runpy``)
from the conftests, because the repo root is deliberately not on ``sys.path``;
found by walking up, so mutmut's copies under ``mutants/`` reach this same file.
"""

from __future__ import annotations

import atexit
import os
import shutil
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterator

ENV_VAR = "UTERM_DEV_TOKEN_PATH"


def _is_temporary(path: Path) -> bool:
    roots = {Path(tempfile.gettempdir()).resolve(), Path("/tmp").resolve()}  # nosec B108
    return not roots.isdisjoint(path.resolve().parents)


def _discard(directory: str, owner: int) -> None:
    # A forked child (mutmut runs one per mutant) inherits the exit handler but
    # not the directory: only the process that made it may remove it.
    if os.getpid() == owner:
        shutil.rmtree(directory, ignore_errors=True)


def isolate_dev_token() -> Path:
    """Point ``UTERM_DEV_TOKEN_PATH`` into a temporary directory.

    A path that is already temporary is kept, so a child process shares the
    location its parent chose. Anything else is replaced, including a path the
    caller's shell exported: that is somebody's real token.
    """
    configured = os.environ.get(ENV_VAR)
    if configured and _is_temporary(Path(configured)):
        return Path(configured)
    directory = tempfile.mkdtemp(prefix="uterm-dev-token-")
    atexit.register(_discard, directory, os.getpid())
    path = Path(directory) / "dev_token"
    os.environ[ENV_VAR] = str(path)
    return path


def default_token_state(home: Path) -> tuple[int | None, int | None] | None:
    """When the real token and its directory last changed, or ``None`` if unreadable.

    Both are needed: rewriting a file does not touch its directory's mtime, and
    creating or replacing one is clearest on the directory.
    """
    directory = home / ".cache" / "uterm"

    def _mtime(path: Path) -> int | None:
        try:
            return path.stat().st_mtime_ns
        except FileNotFoundError:
            return None

    try:
        return _mtime(directory), _mtime(directory / "dev_token")
    except OSError:
        return None


# Taken at import, i.e. before collection: that is when the overwrite happened.
_HOME = Path.home()
_STATE_AT_IMPORT = default_token_state(_HOME)


def default_dev_token_untouched() -> Iterator[None]:
    """Fail the session if the operator's real dev token was written during it.

    The body of an autouse session fixture; each conftest wraps it, so that the
    scripts importing this module do not need pytest.
    """
    yield
    if _STATE_AT_IMPORT is None or "MUTANT_UNDER_TEST" in os.environ:
        return
    if default_token_state(_HOME) != _STATE_AT_IMPORT:
        raise AssertionError(
            f"{_HOME}/.cache/uterm changed during this test session. Either a test wrote the real dev "
            "token (see scripts/dev_token_isolation.py), or a server was started outside the tests meanwhile."
        )
