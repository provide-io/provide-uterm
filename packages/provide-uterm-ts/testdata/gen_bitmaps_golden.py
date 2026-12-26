#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for reading Windows bitmaps (BMP).

A row is a file (`data`, in base64), the size asked for, and what the reference draws
of it, or null when it refuses the file. The size is the file's own, so that no colour
is changed by scaling. The reference reads the files with Pillow; this port does it
itself, and there is a row for each thing that a bitmap may say of itself:

* 1 to 32 bits for a pixel, with a palette or masks, bottom up and top down;
* each header there is, from OS/2's to the fifth of Windows;
* runs (RLE) with every one of their escapes, and with what overruns a line;
* what is refused, and what ends early.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_bitmaps_golden.py
"""

from __future__ import annotations

import base64
import json
import struct
from pathlib import Path
from typing import Any

from provide.uterm.render.image import image_to_ansi_frames

OUT = Path(__file__).with_name("bitmaps_golden.json")
WIDTH, HEIGHT = 7, 6
RAW, RLE8, RLE4, BITFIELDS = 0, 1, 2, 3
PALETTE = b"".join(bytes(((i * 71) % 256, 255 - i * 13 % 256, i * 17 % 256, 0)) for i in range(256))
GREYS = b"".join(bytes((i, i, i, 0)) for i in range(256))
RGB_16, RGB_15 = (0xF800, 0x7E0, 0x1F), (0x7C00, 0x3E0, 0x1F)


def _bitmap(
    bits: int,
    pixels: bytes,
    *,
    size: int = 40,
    compression: int = RAW,
    palette: bytes = b"",
    masks: tuple[int, ...] = (),
    colors: int = 0,
    width: int = WIDTH,
    height: int = HEIGHT,
    offset: int | None = None,
) -> bytes:
    if size == 12:
        header = struct.pack("<IHHHH", size, width, height, 1, bits)
    else:
        header = struct.pack("<IIiHHIIIIII", size, width, height, 1, bits, compression, len(pixels), 0, 0, colors, 0)
        header += b"".join(struct.pack("<I", mask) for mask in masks)
        header = header.ljust(size, b"\0")
    start = 14 + len(header) + len(palette) if offset is None else offset
    return b"BM" + struct.pack("<IHHI", start + len(pixels), 0, 0, start) + header + palette + pixels


def _rows(bits: int, width: int = WIDTH, height: int = HEIGHT, most: int = 256) -> bytes:
    """Lines of pixels, each filled up to four bytes."""
    out = b""
    for y in range(height):
        line = 0
        for x in range(width):
            value = (x * 23 + y * 41 + 5) % most if bits <= 8 else (x * 0x1B2C3D47 + y * 0x9A8B7C35 + 0x12345678)
            line = (line << bits) | (value % (1 << bits)) if bits <= 8 else line | (value % (1 << bits)) << (x * bits)
        if bits <= 8:
            used = (width * bits + 7) // 8
            data = (line << (used * 8 - width * bits)).to_bytes(used, "big")
        else:
            data = line.to_bytes(width * bits // 8, "little")
        out += data.ljust((len(data) + 3) // 4 * 4, b"\0")
    return out


def _row(name: str, data: bytes) -> dict[str, Any]:
    try:
        frames, _fps = image_to_ansi_frames(data, WIDTH, HEIGHT // 2)
    except Exception:
        return {"name": name, "data": base64.b64encode(data).decode(), "drawn": None}
    return {"name": name, "data": base64.b64encode(data).decode(), "drawn": frames}


def _depths() -> list[dict[str, Any]]:
    out = []
    for bits in (1, 4, 8):
        table = PALETTE[: 4 << bits]
        plain = _bitmap(bits, _rows(bits), palette=table)
        out.append(_row(f"{bits} bits", plain))
        out.append(_row(f"{bits} bits, top down", _bitmap(bits, _rows(bits), palette=table, height=-HEIGHT)))
        out.append(_row(f"{bits} bits, OS/2", _bitmap(bits, _rows(bits), size=12, palette=_threes(table))))
        out.append(_row(f"{bits} bits, no place said", _bitmap(bits, _rows(bits), palette=table, offset=0)))
        # Some programs leave out the palette when they say where the pixels begin.
        out.append(_row(f"{bits} bits, the palette's place said", _bitmap(bits, _rows(bits), palette=table, offset=54)))
        out.append(_row(f"{bits} bits, without its last line", plain[:-4]))
        out.append(_row(f"{bits} bits, without its last byte", plain[:-1]))
    out.append(_row("8 bits, greys", _bitmap(8, _rows(8), palette=GREYS)))
    out.append(_row("1 bit, black and white", _bitmap(1, _rows(1), palette=bytes(4) + b"\xff\xff\xff\0")))
    out.append(_row("8 bits, five colours", _bitmap(8, _rows(8, most=5), palette=PALETTE[:20], colors=5)))
    out.append(_row("8 bits, five colours and others", _bitmap(8, _rows(8, most=9), palette=PALETTE[:20], colors=5)))
    out.append(_row("8 bits, too many colours", _bitmap(8, _rows(8), palette=PALETTE, colors=65537)))
    out.append(_row("8 bits, more colours than numbers", _bitmap(8, _rows(8), palette=PALETTE + PALETTE, colors=512)))
    for bits in (16, 24, 32):
        out.append(_row(f"{bits} bits", _bitmap(bits, _rows(bits))))
        out.append(_row(f"{bits} bits, top down", _bitmap(bits, _rows(bits), height=-HEIGHT)))
        out.append(_row(f"{bits} bits, OS/2", _bitmap(bits, _rows(bits), size=12)))
        out.append(_row(f"{bits} bits, a gap", _bitmap(bits, b"gap!" + _rows(bits), offset=58)))
        out.append(_row(f"{bits} bits, without its last byte", _bitmap(bits, _rows(bits)[:-1])))
    out.extend(_row(f"{bits} bits", _bitmap(bits, _rows(32))) for bits in (0, 2, 64))
    return out


def _threes(table: bytes) -> bytes:
    return b"".join(table[i : i + 3] for i in range(0, len(table), 4))


def _headers() -> list[dict[str, Any]]:
    out = []
    for size in (40, 52, 56, 64, 108, 124):
        out.append(_row(f"a header of {size}", _bitmap(24, _rows(24), size=size)))
        masked = _bitmap(16, _rows(16), size=size, compression=BITFIELDS, masks=RGB_16)
        out.append(_row(f"a header of {size}, masks", masked))
        out.append(_row(f"a header of {size}, palette", _bitmap(4, _rows(4), size=size, palette=PALETTE[:64])))
    out.extend(_row(f"a header of {size}", _bitmap(24, _rows(24), size=size)) for size in (44, 60, 128))
    whole = _bitmap(24, _rows(24))
    out.extend(_row(f"the first {length} bytes", whole[:length]) for length in (2, 14, 17, 40, 54))
    return out


def _masks() -> list[dict[str, Any]]:
    known = [
        (0xFF0000, 0xFF00, 0xFF, 0x0),
        (0xFF000000, 0xFF0000, 0xFF00, 0x0),
        (0xFF000000, 0xFF00, 0xFF, 0x0),
        (0xFF000000, 0xFF0000, 0xFF00, 0xFF),
        (0xFF, 0xFF00, 0xFF0000, 0xFF000000),
        (0xFF0000, 0xFF00, 0xFF, 0xFF000000),
        (0xFF000000, 0xFF00, 0xFF, 0xFF0000),
        (0x0, 0x0, 0x0, 0x0),
    ]
    others = [(0xFF, 0xFF00, 0xFF0000, 0x0), (0x3FF00000, 0xFFC00, 0x3FF, 0xC0000000)]

    def masked(bits: int, masks: tuple[int, ...], size: int) -> dict[str, Any]:
        name = f"{bits} bits, masks {' '.join(f'{mask:x}' for mask in masks)}, a header of {size}"
        return _row(name, _bitmap(bits, _rows(bits), size=size, compression=BITFIELDS, masks=masks))

    out = [masked(32, masks, 56) for masks in known + others]
    out += [masked(32, masks[:3], size) for masks in known + others for size in (40, 52)]
    out += [masked(16, masks, 40) for masks in (RGB_16, RGB_15, (0xF00, 0xF0, 0xF))]
    out += [masked(24, masks, 40) for masks in ((0xFF0000, 0xFF00, 0xFF), (0xFF, 0xFF00, 0xFF0000))]
    out.append(_row("8 bits, masks", _bitmap(8, _rows(8), compression=BITFIELDS, masks=RGB_16, palette=PALETTE)))
    return out


def _runs() -> list[dict[str, Any]]:
    end, line = b"\0\1", b"\0\0"
    full = b"".join(bytes((WIDTH, 11 * y + 3)) + line for y in range(HEIGHT))
    eight: dict[str, bytes] = {
        "whole lines": full + end,
        "without an end": full,
        "single bytes": b"\0\7\1\2\3\4\5\6\7\0" + line + full,
        "an even number of single bytes": b"\0\6\1\2\3\4\5\6" + line + full,
        "a short line": b"\3\11" + line + full,
        "a run too long": b"\20\11" + line + full,
        "two runs too long": b"\4\11\20\12" + line + full,
        "runs without lines": b"\7\11\7\12\7\13" + line + full,
        "single bytes over the line": b"\0\12\1\2\3\4\5\6\7\10\11\12\2\13" + line + full,
        "a step to the right": b"\2\11\0\2\3\0\2\12" + line + full,
        "a step up": b"\2\11\0\2\1\2\2\12" + line + full,
        "a step beyond the end": b"\2\11\0\2\0\372",
        "single bytes to the end": b"\0\2\0\5\0\0\0\2\0\5\0\0" + b"\0\52" + bytes(range(1, 43)),
        "more single bytes than there are pixels": b"\0\2\0\5\0\5\0\2\0\0" + b"\0\100" + bytes(range(1, 65)),
        "an early end": b"\7\11" + line + end,
        "half a run": full[:-3],
        "half a step": full[:-4] + b"\0\2\1",
        "half of the single bytes": full[:-4] + b"\0\7\1\2",
        "an empty line": line + line + full,
        "nothing": b"",
    }
    out = []
    for name, runs in eight.items():
        for bits, kind, table in ((8, RLE8, PALETTE), (4, RLE4, PALETTE[:64])):
            data = _bitmap(bits, runs, compression=kind, palette=table)
            out.append(_row(f"runs of {bits} bits, {name}", data))
    ramp = _bitmap(8, eight["whole lines"], compression=RLE8, palette=GREYS)
    out.append(_row("runs of 8 bits, greys", ramp))
    down = _bitmap(8, eight["whole lines"], compression=RLE8, palette=PALETTE, height=-HEIGHT)
    out.append(_row("runs of 8 bits, top down", down))
    # Whether a byte is left out after single ones goes by its place in the file.
    for name, singles in (("left out", b"\0\6\1\2\3\4\5\6!"), ("read", b"\0\7\1\2\3\4\5\6\7")):
        data = _bitmap(8, singles + line + full, compression=RLE8, palette=PALETTE[:21], colors=5)
        out.append(_row(f"runs of 8 bits, an odd place, the next byte {name}", data))
    out.append(_row("runs of 24 bits", _bitmap(24, _rows(24), compression=RLE8)))
    out.append(_row("a JPEG within", _bitmap(24, _rows(24), compression=4)))
    return out


def main() -> None:
    rows = _depths() + _headers() + _masks() + _runs()
    OUT.write_text(json.dumps({"width": WIDTH, "height": HEIGHT, "rows": rows}, indent=1) + "\n")


if __name__ == "__main__":
    main()
