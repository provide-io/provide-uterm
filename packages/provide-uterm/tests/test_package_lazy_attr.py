#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Cover lazy module attributes on the core package.

``provide/uterm/__init__.py`` exposes selected facades through module
``__getattr__`` (deferred to avoid importing them eagerly). These tests cover
both known lazy modules and the unknown-attribute arm directly.
"""

from __future__ import annotations

import importlib
import subprocess
import sys
from pathlib import Path

import pytest

import provide.uterm as ut

# Collection imports the server and all its frame types. Inspect a fresh
# interpreter with this checkout first, retaining the other installed packages.
_COLD_DECKMUX = """
import sys
sys.path.insert(0, sys.argv[1])
import provide.uterm.deckmux

unrelated = {
    "provide.uterm.file_io",
    "provide.uterm.control_channel_builders",
    "provide.uterm.bridge.schemas",
}
eager = unrelated.intersection(sys.modules)
assert not eager, sorted(eager)
assert {"load_txt", "make_resume"} <= set(dir(provide.uterm))
assert not unrelated.intersection(sys.modules)

from provide.uterm import load_txt, make_resume
from provide.uterm import file_io, control_channel_builders
assert load_txt is file_io.load_txt
assert make_resume is control_channel_builders.make_resume
"""


def test_deckmux_import_defers_file_helpers_and_control_builders() -> None:
    src = Path(__file__).resolve().parents[1] / "src"
    child = subprocess.run(
        [sys.executable, "-I", "-B", "-c", _COLD_DECKMUX, str(src)],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert child.returncode == 0, child.stderr


@pytest.mark.parametrize(
    ("module", "names"),
    [
        ("file_io", ("load_ans", "load_txt", "load_palette")),
        (
            "control_channel_builders",
            (
                "make_session_token",
                "make_resume",
                "make_resume_ok",
                "make_resume_failed",
                "make_link_patterns",
                "make_presence_update",
            ),
        ),
    ],
)
def test_package_exports_the_original_helpers(module: str, names: tuple[str, ...]) -> None:
    origin = importlib.import_module(f"provide.uterm.{module}")
    for name in names:
        assert name in ut.__all__
        assert name in dir(ut)
        assert getattr(ut, name) is getattr(origin, name)
        assert vars(ut)[name] is getattr(origin, name)


def test_lazy_frames_attribute_returns_module() -> None:
    assert ut.__getattr__("frames") is importlib.import_module("provide.uterm.frames")


def test_lazy_channels_attribute_returns_module() -> None:
    assert ut.__getattr__("channels") is importlib.import_module("provide.uterm.channels")


def test_unknown_attribute_raises() -> None:
    with pytest.raises(AttributeError):
        ut.__getattr__("definitely_not_an_attribute")
