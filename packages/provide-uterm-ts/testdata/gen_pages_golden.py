#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the pages of the web interface.

* ``pages``: the whole ``html`` of the page ``kind`` for a server with the
  ``[ui]`` settings ``ui`` and the title ``title``. ``vite`` and ``vanilla`` are
  the two manifests of the frontend's build, null for one that is not there.
  ``title`` is the session's name on the pages that show a session, and ``gateway``
  whether the server has one to log in through with an SSH key.
* ``cookies``: the ``Set-Cookie`` values of a page, in order. ``name`` is the
  principal's, ``headers`` the request's, and ``share`` the token of the share
  link the page was reached with, null without one.
* ``terminal``: the page of ``uterm proxy``, a bare terminal on the socket at
  ``path``: its whole ``html``, or null when the build has no terminal.

# uv-package: provide-uterm-server

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_pages_golden.py
"""

from __future__ import annotations

import json
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from starlette.requests import Request
from starlette.responses import HTMLResponse

from provide.uterm.server import ui
from provide.uterm.server.config_schema import UiConfig, mount_prefix
from provide.uterm.server.routes.pages import _is_secure_request, _set_page_cookies

HERE = Path(__file__).resolve().parent
OUTPUT = HERE / "pages_golden.json"
CSHARP = HERE.parents[1] / "provide-uterm-csharp/tests/Provide.Uterm.Tests/testdata/pages_golden.json"

KINDS = ("dashboard", "connect", "session", "operator", "replay", "inspect", "ssh-keys")
SESSION_ID = "s-1"

REACT: dict[str, Any] = {"src/main.tsx": {"file": "assets/main-1.js", "css": ["assets/a.css", "assets/b.css"]}}
PLAIN: dict[str, Any] = {"src/hijack.ts": {"file": "assets/hijack-1.js"}}
#: The two manifests of a build, by what is odd about it.
BUILDS: list[tuple[Any, Any]] = [
    (REACT, PLAIN),
    (None, PLAIN),
    (None, None),
    ({}, {}),
    ({"src/main.tsx": "text"}, {"src/hijack.ts": "text"}),
    ({"src/main.tsx": {"css": "text"}}, {"src/hijack.ts": {}}),
    ({"src/main.tsx": {"file": ""}}, {"src/hijack.ts": {"file": ""}}),
    ({"src/main.tsx": {"css": ["only.css"]}}, None),
    ({"src/main.tsx": {"file": "m'<&>\".js", "css": ["a'.css", 7]}}, {"src/hijack.ts": {"file": "h'.js"}}),
]
#: Settings that change what a page loads and where it says the server is.
SETTINGS: list[dict[str, str]] = [
    {},
    {"app_path": "/", "assets_path": "/static"},
    {"app_path": "/ui/"},
    {"xterm_cdn_integrity": "sha384-abc", "fitaddon_cdn_integrity": "sha384-d'ef"},
    {"xterm_cdn": "", "fitaddon_cdn": "", "fonts_cdn": ""},
    {"xterm_cdn": "/v'endor", "fonts_cdn": "https://fonts.example/css?a=1&b=2"},
]
TITLES = ["</script><!--<script>", "a & 'b' \"c\"", "h\u00e9llo \u2713 \U0001f600", ""]


def _page(kind: str, title: str, settings: UiConfig, gateway: bool) -> str:
    where = {"app_path": mount_prefix(settings.app_path)}
    loads = {
        name: getattr(settings, name)
        for name in ("xterm_cdn", "fitaddon_cdn", "fonts_cdn", "xterm_cdn_integrity", "fitaddon_cdn_integrity")
    }
    if kind == "dashboard":
        return ui.operator_dashboard_html(title, where["app_path"], settings.assets_path, ssh_keys=gateway, **loads)
    if kind == "ssh-keys":
        return ui.ssh_keys_page_html(title, settings.assets_path, where["app_path"])
    if kind == "connect":
        return ui.connect_page_html(title, settings.assets_path, where["app_path"], **loads)
    if kind == "replay":
        return ui.replay_page_html(title, settings.assets_path, SESSION_ID, **where, **loads)
    if kind == "inspect":
        return ui.inspect_page_html(title, settings.assets_path, SESSION_ID, **where, **loads)
    return ui.session_page_html(title, settings.assets_path, SESSION_ID, operator=kind == "operator", **where, **loads)


def _pages() -> list[dict[str, Any]]:
    asked = [(kind, "Lab", build, {}, False) for kind in KINDS for build in BUILDS]
    asked += [
        (kind, "Lab", BUILDS[0], settings, False)
        for kind in ("dashboard", "session", "ssh-keys")
        for settings in SETTINGS[1:]
    ]
    asked += [(kind, title, BUILDS[1], {}, False) for kind in ("connect", "session", "replay") for title in TITLES]
    asked += [("dashboard", "Lab", BUILDS[0], settings, True) for settings in SETTINGS[:2]]
    rows = []
    for kind, title, (vite, vanilla), settings, gateway in asked:
        ui._vite_manifest, ui._vite_manifest_loaded = vite, True
        ui._vanilla_manifest, ui._vanilla_manifest_loaded = vanilla, True
        html = _page(kind, title, UiConfig(**settings), gateway)
        rows.append(
            {"kind": kind, "title": title, "ui": settings, "gateway": gateway, "vite": vite, "vanilla": vanilla}
            | {"html": html}
        )
    return rows


def _cookies() -> list[dict[str, Any]]:
    bearer = {"authorization": "Bearer a.b-c_d"}
    asked: list[dict[str, Any]] = [
        {},
        {"kind": "session"},
        {"headers": bearer},
        {"headers": bearer, "name": "anonymous"},
        {"headers": bearer, "mode": "dev_token"},
        {"headers": {"authorization": "Basic x"}},
        {"headers": {"cookie": "uterm_token=t.o-k"}},
        {"headers": {**bearer, "x-forwarded-proto": "HTTPS, http"}},
        {"headers": {"x-forwarded-proto": "http"}},
        {"name": "alice@example"},
        {"name": 'a;b x="1\\", c'},
        {"name": "h\u00e9 ~"},
        {"name": ""},
        {"kind": "session", "share": "tok-1"},
        {"kind": "operator", "share": "tok-1", "headers": {"x-forwarded-proto": "https"}},
        {"kind": "session", "share": "tok-1", "headers": {"x-forwarded-proto": "https"}, "secure": False},
        {"kind": "session", "share": "tok-1", "same_site": "strict"},
        {"kind": "dashboard", "share": "tok-1"},
    ]
    rows = []
    for given in asked:
        row = {"kind": "dashboard", "name": "alice", "headers": {}, "mode": "jwt", "share": None} | given
        row = {"secure": True, "same_site": "lax"} | row
        raw = [(key.encode(), value.encode()) for key, value in row["headers"].items()]
        scope = {"type": "http", "scheme": "http", "headers": raw, "path": "/", "state": {}}
        request = Request(scope)
        request.state.uterm_share_token = row["share"]
        config = SimpleNamespace(
            auth=SimpleNamespace(
                mode=row["mode"],
                principal_cookie="uterm_principal",
                surface_cookie="uterm_surface",
                token_cookie="uterm_token",  # noqa: S106 # nosec B106 - the name of a cookie
            ),
            tunnel=SimpleNamespace(cookie_secure=row["secure"], cookie_samesite=row["same_site"]),
        )
        response = HTMLResponse("")
        surface = "user" if row["kind"] == "session" else "operator"
        shown = None if row["kind"] in {"dashboard", "connect"} else SESSION_ID
        secure = _is_secure_request(request)
        _set_page_cookies(response, request, config, row["name"], surface, secure=secure, session_id=shown)  # type: ignore[arg-type]
        rows.append(row | {"set": response.headers.getlist("set-cookie")})
    return rows


def _terminals() -> list[dict[str, Any]]:
    script = {"file": "assets/terminal-1.js"}
    both = {"src/terminal.ts": script, "terminal.html": {"css": ["assets/t.css", "a'<.css"]}}
    asked: list[dict[str, Any]] = [
        {"vanilla": both},
        {"vanilla": {"src/terminal.ts": script}},
        {"vanilla": {"src/terminal.ts": script, "terminal.html": "text"}},
        {"vanilla": {"src/terminal.ts": {"file": 7}, "terminal.html": {"css": "text"}}},
        {"vanilla": {"src/terminal.ts": {}}},
        {"vanilla": {"src/terminal.ts": "text"}},
        {"vanilla": {"terminal.html": {"css": ["a.css"]}}},
        {"vanilla": None},
        {"vanilla": both, "path": "/ws/</script>'\"&\u2028", "title": "uterm \u2014 <h>:23 & 'co'"},
        {"vanilla": both, "assets": "/a'b", "ui": SETTINGS[3]},
        {"vanilla": both, "ui": SETTINGS[4]},
    ]
    rows = []
    for given in asked:
        row = {"title": "uterm", "assets": "/static", "path": "/ws/terminal", "ui": {}} | given
        ui._vanilla_manifest, ui._vanilla_manifest_loaded = row["vanilla"], True
        html = ui.terminal_page_html(row["title"], row["assets"], row["path"], UiConfig(**row["ui"]))
        rows.append(row | {"html": html})
    return rows


def main() -> None:
    corpus = {"pages": _pages(), "cookies": _cookies(), "terminal": _terminals()}
    text = json.dumps(corpus, indent=2, ensure_ascii=True) + "\n"
    for path in (OUTPUT, CSHARP):
        path.write_text(text, encoding="utf-8")


if __name__ == "__main__":
    main()
