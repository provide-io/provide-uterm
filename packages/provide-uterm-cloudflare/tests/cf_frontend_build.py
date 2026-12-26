#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A build of the frontend for the tests, which gives its files names nobody can know."""

from __future__ import annotations

import json
import re
import secrets
from pathlib import Path

from provide.uterm.cloudflare.ui.assets import APPLICATION, MANIFEST

_LOADED = re.compile(r"""(?:src|href)=["']([^"']+)["']""")


def write_build(folder: Path) -> dict[str, object]:
    """Put a build into *folder*. @returns what its manifest says of the application."""
    script, first, second = (f"assets/main-{secrets.token_hex(4)}.{kind}" for kind in ("js", "css", "css"))
    entry: dict[str, object] = {"file": script, "css": [first, second], "isEntry": True}
    (folder / "assets").mkdir(parents=True)
    for name in (script, first, second):
        (folder / name).write_text(f"/* {name} */", encoding="utf-8")
    (folder / MANIFEST).write_text(json.dumps({APPLICATION: entry}), encoding="utf-8")
    return entry


def loaded_from_the_worker(page: str) -> list[str]:
    """What the HTML of a page loads, except from other hosts."""
    return [url for url in _LOADED.findall(page) if "://" not in url]
