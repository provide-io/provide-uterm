#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for reading TIFF pictures.

A row is a file (`data`, in base64), the size asked for, and what the reference draws
of it, or null when it refuses the file. The size is the file's own, so that no colour
is changed by scaling. The reference reads the files with Pillow; this port does it
itself, and there is a row for each thing that a page may say of itself:

* grey, colours and a palette, of 1 to 16 bits, in both orders of bytes and of bits;
* opacity, by which the colours are multiplied or not, and numbers without a meaning;
* strips and tiles, also with the numbers of a pixel in planes of their own;
* what is not packed, LZW, deflate and PackBits, also written as differences;
* the ways a page can be turned, several pages, what is refused, and what ends early.

Left out are the files of which Pillow draws something else than their picture: it takes
grey of 12 and 16 bits for a number that is not a colour, reads one byte of the two in
planes of 16 bits that are not packed, and fills with black what a damaged file lacks.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_tiffs_golden.py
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

OUT = Path(__file__).with_name("tiffs_golden.json")
WIDTH, HEIGHT = 7, 6
RAW, LZW, DEFLATE, ADOBE_DEFLATE, PACK_BITS = 1, 5, 32946, 8, 32773
WHITE_IS_ZERO, BLACK_IS_ZERO, RGB, PALETTE = 0, 1, 2, 3
SHORT, LONG = 3, 4
TURNED = bytes(int(f"{byte:08b}"[::-1], 2) for byte in range(256))

Tags = dict[int, tuple[int, list[int]]]


def _file(pages: list[tuple[Tags, list[bytes]]], order: str = "<", loop: bool = False) -> bytes:
    """A file of these pages, each with what it says of itself and its strips or tiles."""
    out = bytearray(struct.pack(order + "2sHI", b"II" if order == "<" else b"MM", 42, 0))
    link = 4
    first = 0
    for tags, parts in pages:
        places = []
        for part in parts:
            places.append(len(out))
            out += part
        kind = 324 if 322 in tags else 273
        lengths = [len(part) for part in parts]
        said: Tags = {kind: (LONG, places), kind + (1 if kind == 324 else 6): (LONG, lengths), **tags}
        entries = b""
        for tag, (size, values) in sorted(said.items()):
            data = struct.pack(order + {SHORT: "H", LONG: "I"}[size] * len(values), *values)
            if len(data) > 4:
                out += b"\0" * (len(out) % 2)
                place = len(out)
                out += data
                data = struct.pack(order + "I", place)
            entries += struct.pack(order + "HHI", tag, size, len(values)) + data.ljust(4, b"\0")
        out += b"\0" * (len(out) % 2)
        start = len(out)
        first = first or start
        struct.pack_into(order + "I", out, link, start)
        out += struct.pack(order + "H", len(said)) + entries
        link = len(out)
        out += bytes(4)
    if loop:
        struct.pack_into(order + "I", out, link, first)
    return bytes(out)


def _numbers(bits: int, channels: int, width: int, height: int) -> list[list[list[int]]]:
    return [
        [
            [(x * 7919 + y * 104729 + c * 1299709 + 4242) % 65521 % (1 << bits) for c in range(channels)]
            for x in range(width)
        ]
        for y in range(height)
    ]


def _packed(values: list[int], bits: int, order: str) -> bytes:
    if bits == 16:
        return struct.pack(f"{order}{len(values)}H", *values)
    text = "".join(f"{value:0{bits}b}" for value in values)
    return bytes(int(text[i : i + 8].ljust(8, "0"), 2) for i in range(0, len(text), 8))


def _lzw(data: bytes) -> bytes:
    """Pack by LZW as TIFF has it, with every code that a dictionary of 12 bits can hold."""
    out = ""
    codes: dict[bytes, int] = {}
    bits = 9

    def clear() -> None:
        nonlocal codes, bits, out
        out += f"{256:0{bits}b}"
        codes = {bytes((i,)): i for i in range(256)}
        bits = 9

    clear()
    known = 258
    piece = b""
    for byte in data:
        longer = piece + bytes((byte,))
        if longer in codes:
            piece = longer
            continue
        out += f"{codes[piece]:0{bits}b}"
        codes[longer] = known
        known += 1
        bits = 9 if known < 512 else 10 if known < 1024 else 11 if known < 2048 else 12
        if known == 4095:
            clear()
            known = 258
        piece = bytes((byte,))
    if piece:
        out += f"{codes[piece]:0{bits}b}"
        known += 1
        bits = 9 if known < 512 else 10 if known < 1024 else 11 if known < 2048 else 12
    out += f"{257:0{bits}b}"
    return bytes(int(out[i : i + 8].ljust(8, "0"), 2) for i in range(0, len(out), 8))


def _pack_bits(data: bytes) -> bytes:
    out = b""
    at = 0
    while at < len(data):
        same = 1
        while at + same < len(data) and same < 128 and data[at + same] == data[at]:
            same += 1
        if same > 1:
            out += bytes((257 - same, data[at]))
            at += same
        else:
            some = data[at : at + 3]
            # A byte that says nothing may stand anywhere.
            out += b"\x80" + bytes((len(some) - 1,)) + some
            at += len(some)
    return out


PACK = {RAW: bytes, LZW: _lzw, DEFLATE: zlib.compress, ADOBE_DEFLATE: zlib.compress, PACK_BITS: _pack_bits}


def _page(
    kind: int = RGB,
    bits: int = 8,
    channels: int = 0,
    *,
    order: str = "<",
    compression: int = RAW,
    rows: int = HEIGHT,
    tile: tuple[int, int] | None = None,
    planes: bool = False,
    differences: bool = False,
    turned_bits: bool = False,
    width: int = WIDTH,
    height: int = HEIGHT,
    extras: list[int] | None = None,
    tags: Tags | None = None,
) -> tuple[Tags, list[bytes]]:
    channels = channels or (3 if kind == RGB else 1)
    pixels = _numbers(bits, channels, width, height)
    wide, high = tile or (width, rows)
    parts = []
    for plane in range(channels) if planes else (None,):
        for top in range(0, height, high):
            for left in range(0, width, wide):
                data = b""
                for y in range(top, top + high if tile else min(top + high, height)):
                    line = []
                    for x in range(left, left + wide):
                        pixel = pixels[y][x] if y < height and x < width else [0] * channels
                        line.append(pixel if plane is None else [pixel[plane]])
                    if differences:
                        whole = 1 << bits
                        before = [[0] * len(line[0]), *line]
                        line = [
                            [(a - b) % whole for a, b in zip(p, q, strict=True)]
                            for p, q in zip(line, before, strict=False)
                        ]
                    data += _packed([value for pixel in line for value in pixel], bits, order)
                packed = PACK[compression](data)
                parts.append(packed.translate(TURNED) if turned_bits else packed)
    said: Tags = {
        256: (LONG, [width]),
        257: (SHORT, [height]),
        258: (SHORT, [bits] * channels),
        259: (SHORT, [compression]),
        262: (SHORT, [kind]),
        277: (SHORT, [channels]),
    }
    if tile:
        said |= {322: (SHORT, [wide]), 323: (SHORT, [high])}
    else:
        said[278] = (SHORT, [rows])
    if planes:
        said[284] = (SHORT, [2])
    if differences:
        said[317] = (SHORT, [2])
    if turned_bits:
        said[266] = (SHORT, [2])
    if extras is not None:
        said[338] = (SHORT, extras)
    if kind == PALETTE:
        said[320] = (SHORT, [(i * 9173 + 77) % 65536 for i in range(3 << min(bits, 8))])
    return said | (tags or {}), parts


def _row(name: str, data: bytes) -> dict[str, Any]:
    row: dict[str, Any] = {"name": name, "data": base64.b64encode(data).decode(), "drawn": None}
    try:
        row["drawn"] = image_to_ansi_frames(data, WIDTH, HEIGHT // 2)[0]
    except Exception:
        return row
    return row


def _kinds() -> list[dict[str, Any]]:
    out = []
    for order in "<", ">":
        for kind, name, depths in (
            (WHITE_IS_ZERO, "white is zero", (1, 2, 4, 8)),
            (BLACK_IS_ZERO, "black is zero", (1, 2, 4, 8)),
            (PALETTE, "a palette", (1, 2, 4, 8, 16)),
            (RGB, "colours", (4, 8, 16)),
        ):
            for bits in depths:
                out.append(_row(f"{name}, {bits} bits, {order}", _file([_page(kind, bits, order=order)], order)))
                for compression in (LZW, PACK_BITS):
                    page = _page(kind, bits, order=order, compression=compression)
                    out.append(_row(f"{name}, {bits} bits, {order}, packed by {compression}", _file([page], order)))
    for bits in (1, 2, 4, 8):
        for compression in PACK:
            page = _page(BLACK_IS_ZERO, bits, turned_bits=True, compression=compression)
            out.append(_row(f"{bits} bits, the least first, packed by {compression}", _file([page])))
    for kind, name in ((5, "CMYK"), (6, "YCbCr"), (8, "Lab"), (4, "a mask"), (32803, "a sensor")):
        out.append(_row(name, _file([_page(kind, 8, 4 if kind == 5 else 3)])))
    out.append(_row("floating point", _file([_page(BLACK_IS_ZERO, 16, tags={339: (SHORT, [3])})])))
    out.append(_row("uneven bits", _file([_page(RGB, 8, tags={258: (SHORT, [5, 6, 5])})])))
    return out


def _opacity() -> list[dict[str, Any]]:
    out = []
    for kind, bits, colors in ((BLACK_IS_ZERO, 8, 1), (PALETTE, 8, 1), (RGB, 8, 3), (RGB, 16, 3)):
        for extra in (0, 1, 2):
            data = _file([_page(kind, bits, colors + 1, extras=[extra])])
            out.append(_row(f"kind {kind}, {bits} bits, one more of meaning {extra}", data))
    out.append(_row("colours, one more unsaid", _file([_page(RGB, 8, 4)])))
    out.append(_row("colours, one more of Corel's", _file([_page(RGB, 8, 4, extras=[999])])))
    out.extend(_row(f"colours, two more {e}", _file([_page(RGB, 8, 5, extras=[e, 0])])) for e in (0, 1, 2))
    out.extend(_row(f"colours, three more {e}", _file([_page(RGB, 8, 6, extras=[e, 0, 0])])) for e in (0, 1, 2))
    planes = _page(RGB, 8, 4, extras=[2], planes=True, compression=LZW)
    out.append(_row("colours and opacity in planes", _file([planes])))
    return out


def _parts() -> list[dict[str, Any]]:
    out = []
    for compression in PACK:
        for differences in (False, True) if compression in (LZW, DEFLATE, ADOBE_DEFLATE) else (False,):
            for bits in (8, 16):
                for order in "<", ">":
                    how = f"packed by {compression}, {bits} bits, {order}{', differences' if differences else ''}"
                    options: dict[str, Any] = {"order": order, "compression": compression, "differences": differences}
                    for name, shape in (
                        ("strips of 4", {"rows": 4}),
                        ("tiles", {"tile": (16, 16)}),
                        ("planes", {"rows": 4, "planes": True}),
                    ):
                        if name == "planes" and bits == 16 and compression == RAW:
                            continue
                        out.append(_row(f"{name}, {how}", _file([_page(RGB, bits, **options, **shape)], order)))
    out.append(_row("small tiles", _file([_page(RGB, 8, width=33, height=18, tile=(16, 16), compression=LZW)])))
    out.append(_row("a strip for each line", _file([_page(RGB, 8, rows=1)])))
    out.append(_row("tiles of grey bits", _file([_page(BLACK_IS_ZERO, 1, tile=(16, 16), compression=PACK_BITS)])))
    out.append(_row("a dictionary that fills", _file([_page(RGB, 8, width=80, height=60, rows=60, compression=LZW)])))
    flat = _page(RGB, 8, width=80, height=60, rows=60, compression=LZW)
    flat[1][0] = _lzw(bytes(80 * 60 * 3))
    out.append(_row("one colour, by LZW", _file([flat])))
    flat = _page(RGB, 8, compression=PACK_BITS)
    flat[1][0] = _pack_bits(bytes((9,)) * WIDTH * HEIGHT * 3)
    out.append(_row("one colour, by PackBits", _file([flat])))
    return out


def _pages() -> list[dict[str, Any]]:
    out = [
        _row(f"turned {way}", _file([_page(RGB, 8, compression=how, tags={274: (SHORT, [way])})]))
        for way in range(10)
        for how in (RAW, LZW)
    ]
    three = [_page(RGB), _page(BLACK_IS_ZERO, 8, compression=LZW), _page(PALETTE, 4, width=3, height=9, rows=9)]
    out.append(_row("three pages", _file(three)))
    out.append(_row("pages without an end", _file(three, loop=True)))
    out.append(_row("a second page that is not read", _file([_page(RGB), _page(4)])))
    return out


def _damaged() -> list[dict[str, Any]]:
    out = []
    for compression in PACK:
        tags, (part,) = _page(RGB, 8, compression=compression)
        out.append(_row(f"half of what is packed by {compression}", _file([(tags, [part[: len(part) // 2]])])))
    for tag, name in ((256, "width"), (257, "height"), (262, "kind"), (277, "number of numbers"), (258, "bits")):
        tags, parts = _page(RGB)
        del tags[tag]
        out.append(_row(f"no {name}", _file([(tags, parts)])))
    tags, parts = _page(BLACK_IS_ZERO, 1)
    for tag in (258, 259, 277, 278):
        del tags[tag]
    out.append(_row("only what has to be said", _file([(tags, parts)])))
    whole = _file([_page(RGB)])
    out.extend(_row(f"the first {length} bytes", whole[:length]) for length in (4, 8))
    return out


def _saved() -> list[dict[str, Any]]:
    """What Pillow writes itself, which is what a program would."""
    out = []
    for mode in ("1", "L", "LA", "P", "RGB", "RGBA", "CMYK"):
        image = Image.new("RGB", (WIDTH, HEIGHT))
        image.putdata([tuple(pixel) for line in _numbers(8, 3, WIDTH, HEIGHT) for pixel in line])
        for how in ("raw", "tiff_lzw", "tiff_adobe_deflate", "packbits"):
            name = f"saved, {mode}, {how}"
            if mode == "P" and how == "tiff_adobe_deflate":
                # libtiff builds compress the palette indices differently. Pin only the input.
                inputs = json.loads(OUT.with_name("image_inputs.json").read_text(encoding="utf-8"))
                out.append(_row(name, base64.b64decode(inputs[name], validate=True)))
                continue
            data = io.BytesIO()
            image.convert(mode).save(data, "TIFF", compression=how)
            out.append(_row(name, data.getvalue()))
    data = io.BytesIO()
    image.convert("1").save(data, "TIFF", compression="group4")
    out.append(_row("a fax", data.getvalue()))
    data = io.BytesIO()
    image.save(data, "TIFF", compression="jpeg")
    out.append(_row("a JPEG within", data.getvalue()))
    return out


def main() -> None:
    rows = _kinds() + _opacity() + _parts() + _pages() + _damaged() + _saved()
    OUT.write_text(json.dumps({"width": WIDTH, "height": HEIGHT, "rows": rows}, indent=1) + "\n")


if __name__ == "__main__":
    main()
