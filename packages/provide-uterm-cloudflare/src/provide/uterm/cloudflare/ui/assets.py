#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The files of the frontend's build, which the deployment has with it."""

from __future__ import annotations

import importlib.resources
from contextlib import suppress
from pathlib import Path
from typing import TYPE_CHECKING

from provide.telemetry import get_logger

from provide.uterm.json_nesting import loads

if TYPE_CHECKING:
    from collections.abc import Iterator
    from importlib.resources.abc import Traversable

    from provide.uterm.cloudflare.cf_types import Response
else:
    try:
        from provide.uterm.cloudflare.cf_types import Response
    except Exception:
        from cf_types import Response  # type: ignore[import-not-found]

logger = get_logger(__name__)

_MIME = {
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
}

# Where the build says which file is which, and what it calls the application.
MANIFEST = "vite-manifest.json"
APPLICATION = "src/main.tsx"

# The folder of the build that has everything but the pages.
_BUILD_FOLDER = "assets"

# Static directory co-located with this file (populated at build time in Docker).
_LOCAL_STATIC = Path(__file__).parent / "static"


def _folders() -> Iterator[Traversable]:
    """Where a build may be, the first one first."""
    # When the package is properly installed (CPython).
    with suppress(ModuleNotFoundError, TypeError):
        yield importlib.resources.files("provide.uterm.cloudflare.ui") / "static"
    # Beside this file, where wrangler's build command puts it.
    yield _LOCAL_STATIC
    # In the server package, which is installed or vendored alongside this one.
    with suppress(ModuleNotFoundError, TypeError):
        yield importlib.resources.files("provide.uterm.server") / "frontend"


def read_asset_text(path: str) -> str | None:
    """Return the raw text content of an asset, or None if not found."""
    rel = path.lstrip("/")
    if ".." in rel.split("/"):
        return None
    for folder in _folders():
        with suppress(OSError):
            target = folder / rel
            if target.is_file():
                return target.read_text(encoding="utf-8")
    return None


def serve_asset(path: str) -> Response:
    """Serve a file of the build.

    The pages of the build name their files relative to themselves, so one that
    is served at the top asks for them without the folder that they are in.
    """
    rel = path.lstrip("/")
    if ".." in rel.split("/"):
        return Response("forbidden", status=403, headers={"content-type": "text/plain"})
    text = read_asset_text(rel)
    if text is None:
        text = read_asset_text(f"{_BUILD_FOLDER}/{rel}")
    if text is None:
        return Response("not found", status=404, headers={"content-type": "text/plain"})
    mime = _MIME.get(Path(rel).suffix.lower(), "application/octet-stream")
    return Response(text, status=200, headers={"content-type": mime})


def application_files() -> tuple[str, list[str]] | None:
    """The script of the application and its styles, or None while it has not been built."""
    text = read_asset_text(MANIFEST)
    if text is None:
        return None
    try:
        entry = loads(text)[APPLICATION]
        return str(entry["file"]), [str(name) for name in entry.get("css", [])]
    except (ValueError, KeyError, TypeError) as exc:
        logger.warning("the manifest of the frontend names no application: %r", type(exc).__name__)
        return None
