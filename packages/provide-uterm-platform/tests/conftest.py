#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Shared by every suite of this package: the operator's dev token stays theirs."""

from __future__ import annotations

import runpy
from pathlib import Path

import pytest

# --- Dev token: never the operator's own ------------------------------------
# Before anything below can import a server: modules here build one while being
# imported, which is too early for a fixture. See scripts/dev_token_isolation.py.
_isolation = runpy.run_path(
    str(next(p for d in Path(__file__).resolve().parents if (p := d / "scripts" / "dev_token_isolation.py").is_file()))
)
_isolation["isolate_dev_token"]()
default_dev_token_untouched = pytest.fixture(autouse=True, scope="session")(_isolation["default_dev_token_untouched"])
one_loop_per_app = runpy.run_path(
    str(next(p for d in Path(__file__).resolve().parents if (p := d / "scripts" / "one_loop_per_app.py").is_file()))
)["one_loop_per_app"]
