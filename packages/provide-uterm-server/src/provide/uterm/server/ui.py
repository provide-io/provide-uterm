#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""HTML helpers for the hosted server UI surfaces."""

from __future__ import annotations

import importlib.resources
import json
from html import escape
from typing import TYPE_CHECKING, Any

from provide.telemetry import get_logger

if TYPE_CHECKING:
    from collections.abc import Mapping

    from provide.uterm.server.config_schema import UiConfig

logger = get_logger(__name__)
# Cached Vite manifest — loaded once on first call.
_vite_manifest: dict[str, Any] | None = None
_vite_manifest_loaded = False

_vanilla_manifest: dict[str, Any] | None = None
_vanilla_manifest_loaded = False


def _read_vanilla_manifest() -> dict[str, Any] | None:
    global _vanilla_manifest, _vanilla_manifest_loaded
    if _vanilla_manifest_loaded:
        return _vanilla_manifest
    _vanilla_manifest_loaded = True
    try:
        manifest_path = (
            importlib.resources.files("provide.uterm.server") / "frontend" / ".vite" / "vanilla-manifest.json"
        )
        if not manifest_path.is_file():
            # Fallback to root dir if vite doesn't use .vite
            manifest_path = importlib.resources.files("provide.uterm.server") / "frontend" / "vanilla-manifest.json"
        if manifest_path.is_file():
            raw = manifest_path.read_text(encoding="utf-8")
            _vanilla_manifest = json.loads(raw)
            logger.info("vanilla_manifest loaded entries=%d", len(_vanilla_manifest or {}))
    except Exception:
        # An unreadable manifest falls back to the unhashed asset names; log it
        # (as the Vite manifest reader does) so a broken build is diagnosable.
        logger.debug("vanilla_manifest read failed", exc_info=True)
    return _vanilla_manifest


def _resolve_vanilla_asset(entry_name: str) -> str:
    manifest = _read_vanilla_manifest()
    if manifest and entry_name in manifest:
        entry = manifest[entry_name]
        if isinstance(entry, dict) and "file" in entry:
            return str(entry["file"])
    # fallback
    return entry_name.split("/")[-1].replace(".ts", ".js")


def _read_vite_manifest() -> dict[str, Any] | None:
    """Read the Vite manifest.json from the frontend package-data.

    Returns the parsed manifest dict, or None if the manifest doesn't exist
    (i.e. the React app hasn't been built yet — vanilla-only mode).
    """
    global _vite_manifest, _vite_manifest_loaded
    if _vite_manifest_loaded:
        return _vite_manifest
    _vite_manifest_loaded = True
    try:
        frontend = importlib.resources.files("provide.uterm.server") / "frontend"
        # package-data-safe path first (setuptools drops leading-dot .vite/)
        candidates = (
            frontend / "vite-manifest.json",
            frontend / ".vite" / "manifest.json",
        )
        manifest_path = next((p for p in candidates if p.is_file()), None)
        if manifest_path is not None:
            raw = manifest_path.read_text(encoding="utf-8")
            _vite_manifest = json.loads(raw)
            logger.info("vite_manifest loaded entries=%d", len(_vite_manifest or {}))
        else:
            logger.debug("vite_manifest not found — React app has not been built")
    except Exception:
        logger.debug("vite_manifest read failed", exc_info=True)
    return _vite_manifest


def _style_tags(entry: Mapping[str, Any], assets_path: str) -> str:
    """Return the <link> tags for the CSS chunks of a Vite manifest entry."""
    css_files = entry.get("css")
    if not isinstance(css_files, list):
        css_files = []
    safe = escape(assets_path)
    return "".join(f"<link rel='stylesheet' href='{safe}/{escape(str(css_file))}'>" for css_file in css_files)


def _vite_entry_tags(assets_path: str) -> str:
    """Return <script>/<link> tags for the Vite React app entry point.

    If the Vite manifest exists, resolves hashed filenames from it.
    Returns empty string if no manifest (vanilla-only mode).
    """
    manifest = _read_vite_manifest()
    if manifest is None:
        return ""
    entry = manifest.get("src/main.tsx")
    if not isinstance(entry, dict):
        return ""
    safe = escape(assets_path)
    tags = _style_tags(entry, assets_path)
    # The JS entry itself
    js_file = entry.get("file")
    if js_file:
        tags += f"<script type='module' src='{safe}/{escape(str(js_file))}'></script>"
    return tags


def _cdn_tags(
    *,
    xterm_cdn: str,
    fitaddon_cdn: str,
    fonts_cdn: str,
    xterm_cdn_integrity: str,
    fitaddon_cdn_integrity: str,
) -> str:
    """Return the tags for what a page loads from elsewhere: xterm.js, its add-on and the font."""
    # SRI: when an integrity hash is provided, emit integrity= and
    # crossorigin=anonymous on the <script> tag so the browser refuses to
    # execute a tampered CDN asset.  This is the primary defense against a
    # compromised third-party CDN exfiltrating share/control tokens from the
    # DOM or making authenticated requests with the page's cookies.
    _xterm_sri = f" integrity='{escape(xterm_cdn_integrity)}' crossorigin='anonymous'" if xterm_cdn_integrity else ""
    _fitaddon_sri = (
        f" integrity='{escape(fitaddon_cdn_integrity)}' crossorigin='anonymous'" if fitaddon_cdn_integrity else ""
    )
    xterm_css = f"<link rel='stylesheet' href='{escape(xterm_cdn)}/css/xterm.css'>" if xterm_cdn else ""
    xterm_js = f"<script src='{escape(xterm_cdn)}/lib/xterm.js'{_xterm_sri}></script>" if xterm_cdn else ""
    fitaddon_js = (
        f"<script src='{escape(fitaddon_cdn)}/lib/addon-fit.js'{_fitaddon_sri}></script>" if fitaddon_cdn else ""
    )
    fonts_link = f"<link href='{escape(fonts_cdn)}' rel='stylesheet'>" if fonts_cdn else ""
    return f"{xterm_css}{fonts_link}{xterm_js}{fitaddon_js}"


def _shell(
    title: str,
    assets_path: str,
    body: str,
    *,
    extra_css: tuple[str, ...] = (),
    scripts: tuple[str, ...] = (),
    pre_vite_modules: tuple[str, ...] = (),
    xterm_cdn: str = "",
    fitaddon_cdn: str = "",
    fonts_cdn: str = "",
    xterm_cdn_integrity: str = "",
    fitaddon_cdn_integrity: str = "",
) -> str:
    vite_tags = _vite_entry_tags(assets_path)
    # When Vite manifest is available, the React app takes over rendering —
    # skip the legacy vanilla JS entry points.
    if vite_tags:
        scripts = ()
        extra_css = ()
    css_links = "".join(f"<link rel='stylesheet' href='{escape(assets_path)}/{escape(name)}'>" for name in extra_css)
    script_tags = "".join(
        f"<script type='module' src='{escape(assets_path)}/{escape(name)}'></script>" for name in scripts
    )
    # pre_vite_modules are type="module" scripts that must execute BEFORE the Vite
    # React bundle so their exports are available when React effects run.
    pre_vite_tags = "".join(
        f"<script type='module' src='{escape(assets_path)}/{escape(name)}'></script>" for name in pre_vite_modules
    )
    cdn_tags = _cdn_tags(
        xterm_cdn=xterm_cdn,
        fitaddon_cdn=fitaddon_cdn,
        fonts_cdn=fonts_cdn,
        xterm_cdn_integrity=xterm_cdn_integrity,
        fitaddon_cdn_integrity=fitaddon_cdn_integrity,
    )
    return (
        "<!DOCTYPE html><html><head><meta charset='UTF-8'>"
        "<meta name='viewport' content='width=device-width, initial-scale=1.0'>"
        f"<title>{escape(title)}</title>"
        f"{css_links}{cdn_tags}"
        f"{pre_vite_tags}"
        f"{vite_tags}"
        f"{body}{script_tags}</html>"
    )


def _bootstrap_tag(payload: Mapping[str, object]) -> str:
    # Every ``<``, not only ``</``: ``<!--<script>`` stops the element's own
    # closing tag from closing it.
    blob = json.dumps(payload).replace("<", "\\u003c")
    return f"<script type='application/json' id='app-bootstrap'>{blob}</script>"


def terminal_page_html(title: str, assets_path: str, ws_path: str, ui: UiConfig) -> str | None:
    """Return the page of a bare terminal on the socket at *ws_path*.

    For a host that has a socket and no server around it. The names of the
    files are the build's, so without a build of the terminal there is no page
    and the answer is None.
    """
    manifest = _read_vanilla_manifest() or {}
    script = manifest.get("src/terminal.ts")
    if not isinstance(script, dict) or "file" not in script:
        return None
    # The page of the build that has the same styles.
    page = manifest.get("terminal.html")
    styles = _style_tags(page, assets_path) if isinstance(page, dict) else ""
    cdn_tags = _cdn_tags(
        xterm_cdn=ui.xterm_cdn,
        fitaddon_cdn=ui.fitaddon_cdn,
        fonts_cdn=ui.fonts_cdn,
        xterm_cdn_integrity=ui.xterm_cdn_integrity,
        fitaddon_cdn_integrity=ui.fitaddon_cdn_integrity,
    )
    # A ``<`` is in a string only, where the escape means the same, and without
    # one the text cannot end the element it is in.
    config = json.dumps({"wsUrl": ws_path, "title": title}).replace("<", "\\u003c")
    return (
        "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>"
        "<meta name='viewport' content='width=device-width, initial-scale=1.0, maximum-scale=1.0'>"
        f"<title>{escape(title)}</title>{styles}{cdn_tags}"
        f"<script type='module' src='{escape(assets_path)}/{escape(str(script['file']))}'></script>"
        "</head><body><div id='app'></div><script type='module'>"
        "await customElements.whenDefined('uterm-terminal');"
        "const terminal = document.createElement('uterm-terminal');"
        f"terminal.config = {config};"
        "document.getElementById('app').appendChild(terminal);"
        "window.demoTerminal = terminal;"
        "terminal.connect();"
        "</script></body></html>"
    )


def operator_dashboard_html(
    title: str,
    app_path: str,
    assets_path: str,
    xterm_cdn: str = "",
    fitaddon_cdn: str = "",
    fonts_cdn: str = "",
    *,
    ssh_keys: bool = False,
    xterm_cdn_integrity: str = "",
    fitaddon_cdn_integrity: str = "",
) -> str:
    """Return the first page. With *ssh_keys* it leads to the page for them."""
    bootstrap: dict[str, object] = {
        "page_kind": "dashboard",
        "title": title,
        "app_path": app_path,
        "assets_path": assets_path,
    }
    if ssh_keys:
        bootstrap["ssh_keys"] = True
    body = (
        "<body>"
        "<div id='app-root'></div>"
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
        f"{_bootstrap_tag(bootstrap)}"
        "</body>"
    )
    return _shell(
        title,
        assets_path,
        body,
        xterm_cdn=xterm_cdn,
        fitaddon_cdn=fitaddon_cdn,
        fonts_cdn=fonts_cdn,
        xterm_cdn_integrity=xterm_cdn_integrity,
        fitaddon_cdn_integrity=fitaddon_cdn_integrity,
    )


def session_page_html(
    title: str,
    assets_path: str,
    session_id: str,
    *,
    operator: bool,
    app_path: str,
    share_role: str | None = None,
    xterm_cdn: str = "",
    fitaddon_cdn: str = "",
    fonts_cdn: str = "",
    xterm_cdn_integrity: str = "",
    fitaddon_cdn_integrity: str = "",
) -> str:
    bootstrap = {
        "page_kind": "operator" if operator else "session",
        "title": title,
        "app_path": app_path,
        "assets_path": assets_path,
        "session_id": session_id,
        "surface": "operator" if operator else "user",
        "share_role": share_role,
    }

    vite_tags = _vite_entry_tags(assets_path)
    app_container = "<div id='app-root'></div>" if vite_tags else "<uterm-session id='app-root'></uterm-session>"

    body = (
        "<body>"
        f"{app_container}"
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
        f"{_bootstrap_tag(bootstrap)}"
        "</body>"
    )
    # The vanilla hijack entry registers the custom elements and self-assembles
    # the <uterm-session>. When the React (vite) app is present it imports and
    # registers those elements itself, so also loading hijack.js would re-run
    # customElements.define() (uterm-approval-prompt, …) and throw — crashing the
    # React mount. Only load it for the vanilla surface.
    pre_vite = () if vite_tags else (_resolve_vanilla_asset("src/hijack.ts"),)
    return _shell(
        title,
        assets_path,
        body,
        pre_vite_modules=pre_vite,
        xterm_cdn=xterm_cdn,
        fitaddon_cdn=fitaddon_cdn,
        fonts_cdn=fonts_cdn,
        xterm_cdn_integrity=xterm_cdn_integrity,
        fitaddon_cdn_integrity=fitaddon_cdn_integrity,
    )


def connect_page_html(
    title: str,
    assets_path: str,
    app_path: str,
    *,
    xterm_cdn: str = "",
    fitaddon_cdn: str = "",
    fonts_cdn: str = "",
    xterm_cdn_integrity: str = "",
    fitaddon_cdn_integrity: str = "",
) -> str:
    """Return the quick-connect page, rendered by the frontend connect-view."""
    bootstrap = {
        "page_kind": "connect",
        "title": title,
        "app_path": app_path,
        "assets_path": assets_path,
    }
    body = (
        "<body>"
        "<div id='app-root'></div>"
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
        f"{_bootstrap_tag(bootstrap)}"
        "</body>"
    )
    return _shell(
        title,
        assets_path,
        body,
        xterm_cdn=xterm_cdn,
        fitaddon_cdn=fitaddon_cdn,
        fonts_cdn=fonts_cdn,
        xterm_cdn_integrity=xterm_cdn_integrity,
        fitaddon_cdn_integrity=fitaddon_cdn_integrity,
    )


def ssh_keys_page_html(title: str, assets_path: str, app_path: str) -> str:
    """Return the page where a person registers their SSH keys.

    What runs in it can open the server to somebody else for good, so it loads
    nothing from another host. It shows no terminal and needs none of it.
    """
    bootstrap = {
        "page_kind": "ssh-keys",
        "title": title,
        "app_path": app_path,
        "assets_path": assets_path,
    }
    body = (
        "<body>"
        "<div id='app-root'></div>"
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
        f"{_bootstrap_tag(bootstrap)}"
        "</body>"
    )
    return _shell(title, assets_path, body)


def inspect_page_html(
    title: str,
    assets_path: str,
    session_id: str,
    *,
    app_path: str,
    share_role: str | None = None,
    xterm_cdn: str = "",
    fitaddon_cdn: str = "",
    fonts_cdn: str = "",
    xterm_cdn_integrity: str = "",
    fitaddon_cdn_integrity: str = "",
) -> str:
    bootstrap = {
        "page_kind": "inspect",
        "title": title,
        "app_path": app_path,
        "assets_path": assets_path,
        "session_id": session_id,
        "surface": "operator",
        "share_role": share_role,
    }
    body = (
        "<body>"
        "<div id='app-root'></div>"
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
        f"{_bootstrap_tag(bootstrap)}"
        "</body>"
    )
    return _shell(
        title,
        assets_path,
        body,
        xterm_cdn=xterm_cdn,
        fitaddon_cdn=fitaddon_cdn,
        fonts_cdn=fonts_cdn,
        xterm_cdn_integrity=xterm_cdn_integrity,
        fitaddon_cdn_integrity=fitaddon_cdn_integrity,
    )


def replay_page_html(
    title: str,
    assets_path: str,
    session_id: str,
    *,
    app_path: str,
    share_role: str | None = None,
    xterm_cdn: str = "",
    fitaddon_cdn: str = "",
    fonts_cdn: str = "",
    xterm_cdn_integrity: str = "",
    fitaddon_cdn_integrity: str = "",
) -> str:
    bootstrap = {
        "page_kind": "replay",
        "title": title,
        "app_path": app_path,
        "assets_path": assets_path,
        "session_id": session_id,
        "surface": "operator",
        "share_role": share_role,
    }
    body = (
        "<body>"
        "<div id='app-root'></div>"
        "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>"
        f"{_bootstrap_tag(bootstrap)}"
        "</body>"
    )
    return _shell(
        f"{title} Replay",
        assets_path,
        body,
        xterm_cdn=xterm_cdn,
        fitaddon_cdn=fitaddon_cdn,
        fonts_cdn=fonts_cdn,
        xterm_cdn_integrity=xterm_cdn_integrity,
        fitaddon_cdn_integrity=fitaddon_cdn_integrity,
    )
