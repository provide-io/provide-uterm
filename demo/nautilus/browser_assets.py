# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Serve the built panels and pinned assets inside Playwright."""

import re
from pathlib import Path
from urllib.parse import urlsplit

root = Path.cwd()
dist = root / "packages/provide-uterm-server/src/provide/uterm/server/frontend"


def route(r):
    url = urlsplit(r.request.url)
    if url.hostname == "localhost":
        file = dist / url.path.lstrip("/")
    elif url.hostname == "cdn.jsdelivr.net":
        file = root / "node_modules" / re.sub(r"@[0-9.]+/", "/", url.path.removeprefix("/npm/"))
        if "/xterm@" in url.path:
            file = root / "node_modules/playwright-xterm" / Path(*file.parts[-2:])
    elif url.hostname == "fonts.googleapis.com":
        return r.fulfill(content_type="text/css", body="")
    else:
        return r.abort()
    if not file.is_file():
        return r.abort()
    return r.fulfill(path=file, headers={"access-control-allow-origin": "*"})
