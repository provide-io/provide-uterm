#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Local overlay checks shared across the five libraries."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from provide.uterm.overlay import LocalOverlay, OverlayEvent

_SPEC = next(
    p / "spec/local_overlay.json" for p in Path(__file__).resolve().parents if (p / "spec/local_overlay.json").is_file()
)
_CASES = json.loads(_SPEC.read_text(encoding="utf-8"))


@pytest.mark.parametrize(("prompt", "cols"), [*_CASES["invalid"], ("a", 2.0), ("\ud800", 20), (None, 2)])
def test_unsafe_or_clipped_prompts_are_rejected(prompt: str, cols: int) -> None:
    with pytest.raises(ValueError):
        LocalOverlay(prompt, cols)


@pytest.mark.parametrize("row", _CASES["cases"], ids=lambda row: row["name"])
def test_one_answer_and_one_repaint(row: dict[str, object]) -> None:
    overlay = LocalOverlay(_CASES["prompt"], _CASES["cols"])
    chunks = row["hex"]
    assert isinstance(chunks, list)
    for index, chunk in enumerate(chunks):
        assert overlay.draw() == _CASES["draw"]
        event = overlay.cancel() if chunk is None else overlay.feed(bytes.fromhex(chunk))
        if index < len(chunks) - 1:
            assert event == OverlayEvent("pending")
        elif row["key"] is None:
            assert event == OverlayEvent("cancelled")
        else:
            assert isinstance(row["key"], str)
            assert event == OverlayEvent("key", row["key"])
    assert overlay.draw() == ""
    assert overlay.feed(b"y") == OverlayEvent("cancelled")
    assert overlay.restore(_CASES["repaint"]) == _CASES["repaint"]
    assert overlay.restore("stale") == ""


def test_disconnect_in_the_middle_of_a_key() -> None:
    overlay = LocalOverlay("界", 3)
    assert overlay.feed(b"\xf0") == OverlayEvent("pending")
    assert overlay.restore("before") == "before"
    assert overlay.cancel() == OverlayEvent("cancelled")
    assert overlay.draw() == ""


def test_bounds_and_large_paste() -> None:
    overlay = LocalOverlay("A" * 2047, 2048)
    assert overlay.feed(b"\x1b[200~" + b"y" * 100_000) == OverlayEvent("pending")
    assert overlay.feed(b"\x1b[201~") == OverlayEvent("cancelled")
