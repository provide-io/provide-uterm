#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for reading and scaling picture files.

A row is a file (`data`, in base64), the size asked for, and what the reference
draws of it. The reference reads files and scales them with Pillow; this port does
both itself, and the rows are where the two must not differ by a single colour:

* every kind of PNG: grey, colours, a palette, with and without opacity or a hidden
  colour, of 1 to 16 bits, interlaced and not, with each of the filters of its rows;
* an animated PNG whose pictures cover a part, stay, go, or give way to what was there;
* a GIF with more codes than its table holds, one with few colours, an interlaced one;
* larger, smaller, and as it is.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_pictures_golden.py
"""

from __future__ import annotations

import base64
import io
import json
import struct
import zlib
from pathlib import Path
from typing import Any

from PIL import Image

from provide.uterm.render.image import image_to_ansi_frames

OUT = Path(__file__).with_name("pictures_golden.json")
SIDE = 11
PASSES = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
PALETTE = bytes(value for i in range(16) for value in (i * 17, 255 - i * 13, (i * 71) % 256))


def _number(x: int, y: int, channel: int, depth: int) -> int:
    """A number for a pixel: a slope, with an edge in it."""
    value = (x * 23 + y * 17 + channel * 61 + (90 if x > y else 0)) % 256
    return value * 257 if depth == 16 else value >> (8 - depth)


def _chunk(name: bytes, body: bytes) -> bytes:
    return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))


def _filtered(row: bytes, above: bytes, step: int, kind: int) -> bytes:
    out = bytearray([kind])
    for i, value in enumerate(row):
        left = row[i - step] if i >= step else 0
        corner = above[i - step] if i >= step else 0
        up = above[i]
        guess = left + up - corner
        nearest = min((left, up, corner), key=lambda side: abs(guess - side))
        out.append((value - [0, left, up, (left + up) // 2, nearest][kind]) % 256)
    return bytes(out)


def png(kind: int, depth: int, *, interlaced: bool = False, hidden: bytes | None = None, side: int = SIDE) -> bytes:
    """A PNG written by hand, for Pillow writes only some of them. Its rows use each filter in turn."""
    channels = CHANNELS[kind]
    step = max(channels * depth // 8, 1)
    raw = b""
    for left, top, right, down in PASSES if interlaced else [(0, 0, 1, 1)]:
        columns = range(left, side, right)
        if not columns:
            continue
        above = bytes((len(columns) * channels * depth + 7) // 8)
        for turn, y in enumerate(range(top, side, down)):
            bits = "".join(f"{_number(x, y, c, depth):0{depth}b}" for x in columns for c in range(channels))
            bits = bits.ljust(len(above) * 8, "0")
            row = int(bits, 2).to_bytes(len(above), "big")
            raw += _filtered(row, above, step, turn % 5)
            above = row
    header = struct.pack(">IIBBBBB", side, side, depth, kind, 0, 0, int(interlaced))
    parts = [_chunk(b"IHDR", header)]
    if kind == 3:
        parts.append(_chunk(b"PLTE", PALETTE[: 3 * 2 ** min(depth, 4)]))
    if hidden is not None:
        parts.append(_chunk(b"tRNS", hidden))
    packed = zlib.compress(raw)
    half = len(packed) // 2
    parts += [_chunk(b"IDAT", packed[:half]), _chunk(b"IDAT", packed[half:]), _chunk(b"IEND", b"")]
    return b"\x89PNG\r\n\x1a\n" + b"".join(parts)


def _slope(mode: str, size: tuple[int, int], turn: int = 0) -> Image.Image:
    image = Image.new("RGBA", size)
    image.putdata(
        [
            ((x * 9 + turn * 80) % 256, (y * 13) % 256, (x * y + turn * 40) % 256, 255 if (x + y) % 5 else 0)
            for y in range(size[1])
            for x in range(size[0])
        ]
    )
    return image.convert(mode)


def _saved(first: Image.Image, kind: str, **options: Any) -> bytes:
    out = io.BytesIO()
    first.save(out, kind, **options)
    return out.getvalue()


def _apng(blend: int, disposals: list[int], *, clear: bool = False, **options: Any) -> bytes:
    """Whole pictures, of which Pillow writes only the part that differs from the one before."""
    first = Image.new("RGBA", (12, 10)) if clear else _slope("RGBA", (12, 10))
    rest = []
    for turn in range(1, len(disposals)):
        image = first.copy()
        image.paste(_slope("RGBA", (5, 4), turn), (turn, 2 * turn))
        rest.append(image)
    return _saved(
        first, "PNG", save_all=True, append_images=rest, duration=125, disposal=disposals, blend=blend, **options
    )


def _files() -> list[tuple[str, bytes]]:
    files = []
    for kind, name in (
        (0, "grey"),
        (2, "colours"),
        (3, "a palette"),
        (4, "grey and opacity"),
        (6, "colours and opacity"),
    ):
        for depth in (1, 2, 4, 8, 16):
            if (depth < 8 and kind not in (0, 3)) or (depth == 16 and kind in (0, 3)):
                continue  # there is no such PNG, or Pillow takes 16-bit grey for something else than a colour
            for interlaced in (False, True):
                label = f"PNG, {name}, {depth} bits{', interlaced' if interlaced else ''}"
                files.append((label, png(kind, depth, interlaced=interlaced)))
    files += [
        ("PNG, grey with one that is hidden", png(0, 8, hidden=struct.pack(">H", _number(3, 4, 0, 8)))),
        (
            "PNG, colours with one that is hidden",
            png(2, 8, hidden=struct.pack(">HHH", *(_number(3, 4, c, 8) for c in range(3)))),
        ),
        ("PNG, interlaced, of three pixels a side", png(2, 8, interlaced=True, side=3)),
        ("PNG, a palette with opacity", png(3, 4, hidden=bytes([0, 255, 90, 200]))),
        ("APNG, pictures that stay", _apng(0, [0, 0, 0])),
        ("APNG, pictures that give way to nothing", _apng(0, [1, 1, 0])),
        ("APNG, pictures that give way to what was there", _apng(0, [0, 2, 0])),
        ("APNG, pictures over what is there", _apng(1, [0, 0, 0])),
        ("APNG, one picture for whoever shows no animation", _apng(0, [0, 0, 0], default_image=True)),
        ("APNG, nothing over nothing", _apng(1, [0, 0], clear=True)),
        ("GIF, more codes than the table holds", _saved(_noise((90, 80)), "GIF")),
        (
            "GIF, few colours",
            _saved(_slope("L", (40, 9)).convert("P", palette=Image.Palette.ADAPTIVE, colors=3), "GIF"),
        ),
        ("GIF, interlaced", _saved(_slope("RGB", (21, 27)), "GIF", interlace=1)),
        ("GIF, not interlaced", _saved(_slope("RGB", (21, 27)), "GIF", interlace=0)),
    ]
    return files


def _noise(size: tuple[int, int]) -> Image.Image:
    image, value = Image.new("L", size), 1
    pixels = []
    for _ in range(size[0] * size[1]):
        value = value * 48271 % 2147483647
        pixels.append(value >> 7 & 255)
    image.putdata(pixels)
    return image


#: Columns and rows: smaller and larger.
SIZES = [(7, 3), (16, 9)]
#: The two directions, one at a time.
LINES = [(12, 5), (12, 8), (5, 5)]
#: Which direction comes first goes by how many lines go: of 10 x 20 pixels, the rows when
#: there go more than twice as many of them as of the columns. The noise shows it.
ORDERS = [(8, 7), (8, 8), (12, 9), (12, 10), (12, 11), (14, 3), (4, 3), (4, 4)]


def _row(name: str, data: bytes, cols: int, rows: int) -> dict[str, Any]:
    frames, fps = image_to_ansi_frames(data, cols=cols, rows=rows)
    encoded = base64.b64encode(data).decode()
    return {"name": name, "data": encoded, "cols": cols, "rows": rows, "frames": frames, "fps": fps}


def _build() -> dict[str, Any]:
    rows = []
    for name, data in _files():
        for cols, height in SIZES:
            rows.append(_row(f"{name}: {cols}x{height}", data, cols, height))
    for cols, height in LINES:
        rows.append(_row(f"12x10 pixels: {cols}x{height}", _saved(_slope("RGBA", (12, 10)), "PNG"), cols, height))
    for cols, height in ORDERS:
        noise = Image.merge("RGB", [_noise((10, 60)).crop((0, 20 * i, 10, 20 * i + 20)) for i in range(3)])
        rows.append(_row(f"10x20 pixels: {cols}x{height}", _saved(noise, "PNG"), cols, height))
    return {"rows": rows}


def main() -> None:
    corpus = _build()
    OUT.write_text(json.dumps(corpus, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(corpus['rows'])} rows)")


if __name__ == "__main__":
    main()
