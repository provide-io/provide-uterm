#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Fail if a script or a config we ship sets an auth mode that was removed.

``auth.mode = "dev"`` and ``"none"`` let every caller name itself. The server
and the Cloudflare worker refuse to start with either, and nothing runs the demo
scripts in CI, so ten files went on asking for one long after it was gone.
Local use is ``dev_token``.

``security.mode = "dev"`` is another setting, and still valid.

Run: ``python scripts/check_removed_auth_modes.py``
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path
from typing import Final

SCANNED_SUFFIXES: Final[tuple[str, ...]] = (
    ".cfg",
    ".cs",
    ".env",
    ".go",
    ".html",
    ".ini",
    ".js",
    ".json",
    ".mjs",
    ".ps1",
    ".py",
    ".rs",
    ".sh",
    ".toml",
    ".ts",
    ".yaml",
    ".yml",
)
SCANNED_NAMES: Final[tuple[str, ...]] = (".dev.vars", ".env", "Dockerfile", "Makefile")

# The refusals themselves and this check, which quote the setting.
QUOTING: Final[frozenset[str]] = frozenset(
    {
        "packages/provide-uterm-csharp/src/Provide.Uterm/ServerAuth/StartupAuth.cs",
        "packages/provide-uterm-go/serverauth/startup.go",
        "packages/provide-uterm-rust/src/serverauth/validate.rs",
        "packages/provide-uterm-server/src/provide/uterm/server/app/auth.py",
        "packages/provide-uterm-ts/src/server/config-guards.ts",
        "scripts/check_removed_auth_modes.py",
    }
)

# What tests hold is not shipped, and they name the removed modes on purpose.
_TEST_DIRECTORIES: Final[frozenset[str]] = frozenset({"testdata", "tests"})
_TEST_FILE: Final[re.Pattern[str]] = re.compile(r"(^test_.*\.py|_test\.go|[.-]test\.ts)$")

_REMOVED: Final[str] = r"""(?:"(?:dev|none)"|'(?:dev|none)')"""
_REMOVED_BARE: Final[str] = r"""["']?(?:dev|none)(?![\w-])"""
PATTERNS: Final[tuple[re.Pattern[str], ...]] = (
    # config.auth.mode = "dev"
    re.compile(rf"\bauth\.mode\s*=\s*{_REMOVED}"),
    # AuthConfig(mode="dev")
    re.compile(rf"\bAuthConfig\([^()]*?\bmode\s*=\s*{_REMOVED}"),
    # "auth": {"mode": "dev"}, auth = { mode = "dev" }
    re.compile(rf"""\bauth["']?\s*[:=]\s*\{{[^{{}}]*?\bmode["']?\s*[:=]\s*{_REMOVED}"""),
    # [auth] on one line of a TOML file, or of a string that holds one, and mode = "dev" on another
    re.compile(rf"^\s*\[auth\][^\[]*?^\s*mode\s*=\s*{_REMOVED}", re.MULTILINE),
    # auth: on one line of a YAML file, and mode: dev below it
    re.compile(rf"^(\s*)auth:[ \t]*\n(?:\1[ \t]+.*\n)*?\1[ \t]+mode:\s*{_REMOVED_BARE}", re.MULTILINE),
    # AUTH_MODE: "dev", AUTH_MODE=dev, --var AUTH_MODE:dev, auth_mode="dev"
    re.compile(rf"""\bauth_mode["']?\s*[:=]\s*{_REMOVED_BARE}""", re.IGNORECASE),
)


def _is_scanned(relative: Path) -> bool:
    if relative.as_posix() in QUOTING:
        return False
    if _TEST_DIRECTORIES.intersection(relative.parts) or _TEST_FILE.search(relative.name):
        return False
    return relative.suffix in SCANNED_SUFFIXES or relative.name.startswith(SCANNED_NAMES)


def find_violations(root: Path, files: list[str]) -> list[str]:
    """``path:line`` of every place that sets a removed mode, among ``files`` below ``root``."""
    found: set[tuple[str, int]] = set()
    for name in files:
        path = root / name
        if not _is_scanned(Path(name)) or not path.is_file():
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        for pattern in PATTERNS:
            found |= {(name, text.count("\n", 0, match.end()) + 1) for match in pattern.finditer(text)}
    return [f"{name}:{line}" for name, line in sorted(found)]


def main() -> int:
    root = Path(__file__).resolve().parents[1]
    listed = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, text=True, check=True).stdout
    violations = find_violations(root, [name for name in listed.split("\0") if name])
    if not violations:
        print("removed auth modes: none set in a shipped script or config")
        return 0
    print("error: auth mode 'dev' or 'none' was removed; use 'dev_token' for local use:\n", file=sys.stderr)
    for violation in violations:
        print(f"  {violation}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
