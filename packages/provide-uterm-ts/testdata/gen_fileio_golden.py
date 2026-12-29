#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for the palette file loader.

A palette file is a JSON list of sixteen integers from 0 to 255. Each case is
the text of the file, because the literal decides and not its value: ``1`` is an
integer, ``1.0`` and ``1e0`` are not, and ``true`` and ``false`` are 1 and 0.

``sgr`` is ``ESC[30m ESC[31m`` upgraded with the loaded palette, so a port that
keeps a boolean as one shows what it would send to a terminal.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_fileio_golden.py
"""

from __future__ import annotations

import json
import tempfile
from pathlib import Path
from typing import Any

from provide.uterm.ansi import upgrade_to_256
from provide.uterm.file_io import load_palette

OUT = Path(__file__).with_name("fileio_golden.json")

_REST = ", ".join(str(index) for index in range(2, 16))


def _entries(first: str, second: str = "1") -> str:
    """A palette file whose first two entries are the given literals."""
    return f"[{first}, {second}, {_REST}]"


PALETTE_CASES: list[tuple[str, str]] = [
    ("sixteen integers", _entries("0")),
    ("the largest value", _entries("255")),
    ("true and false", _entries("true", "false")),
    ("every entry true", "[" + ", ".join(["true"] * 16) + "]"),
    ("negative zero", _entries("-0")),
    ("above the range", _entries("256")),
    ("below the range", _entries("-1")),
    ("far above the range", _entries("123456789012345678901234567890")),
    ("a float that is whole", _entries("1.0")),
    ("an exponent that is whole", _entries("1e0")),
    ("a fraction", _entries("1.5")),
    ("a null", _entries("null")),
    ("a string", _entries('"1"')),
    ("a list", _entries("[1]")),
    ("fifteen entries", f"[0, {_REST}]"),
    ("seventeen entries", f"[0, 1, 1, {_REST}]"),
    ("an empty list", "[]"),
    ("an object", '{"0": 0}'),
    ("a boolean alone", "true"),
]


def _record(name: str, text: str, path: Path) -> dict[str, Any]:
    """What the loader makes of one file."""
    path.write_text(text, encoding="utf-8")
    try:
        palette = load_palette(path)
    except ValueError as exc:
        return {"name": name, "text": text, "palette": None, "error": str(exc), "sgr": None}
    return {
        "name": name,
        "text": text,
        "palette": palette,
        "error": None,
        "sgr": upgrade_to_256("\x1b[30m\x1b[31m", palette),
    }


def main() -> int:
    """Write the golden corpus and report the case count."""
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "palette.json"
        records = [_record(name, text, path) for name, text in PALETTE_CASES]
    corpus = {"generator": "packages/provide-uterm-ts/testdata/gen_fileio_golden.py", "palette": records}
    OUT.write_text(json.dumps(corpus, indent=1, ensure_ascii=True) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(records)} palette cases)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
