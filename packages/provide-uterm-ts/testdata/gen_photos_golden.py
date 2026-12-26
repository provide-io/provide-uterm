#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for reading JPEG and WebP pictures.

A row is a file (`data`, in base64), the size asked for, and what the reference draws
of it and how fast (`fps`, 0 for one without a speed), or null when it refuses the
file. The size is the file's own, so that no colour is changed by scaling. The reference decodes with Pillow. This port has the same two
libraries as WebAssembly, and reads by itself what a file says of its size, its scans
and its frames, and how the frames of a WebP lie over each other:

* JPEG: grey and colours, each way to thin out the colours, one scan and many,
  restarts, colours that are not converted, a turn that is said and not made;
* WebP: with loss and without, with and without opacity, and what lies around it;
* moving WebP: each way to blend a frame and to clear it away, at every place;
* what is refused, and what ends early.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_photos_golden.py
"""

from __future__ import annotations

import base64
import io
import json
import struct
from itertools import product
from pathlib import Path
from typing import Any

from PIL import Image

from provide.uterm.render.image import image_to_ansi_frames

OUT = Path(__file__).with_name("photos_golden.json")
WIDTH, HEIGHT = 18, 14
KEEP, CLEAR = 0, 1
OVER, INSTEAD = 0, 2
Frame = tuple[int, int, Image.Image, int, int]


def _picture(mode: str = "RGB", size: tuple[int, int] = (WIDTH, HEIGHT), seed: int = 0) -> Image.Image:
    image = Image.new("RGBA", size)
    image.putdata(
        [
            (
                (x * 13 + seed * 60) % 256,
                (y * 17 + seed * 25) % 256,
                (x * y * 3 + seed * 90) % 256,
                (0, 60, 128, 200, 255)[(x + y * 2 + seed) % 5],
            )
            for y in range(size[1])
            for x in range(size[0])
        ]
    )
    return image if mode == "RGBA" else image.convert("RGB").convert(mode)


def _saved(image: Image.Image, kind: str, **options: Any) -> bytes:
    data = io.BytesIO()
    image.save(data, kind, **options)
    return data.getvalue()


def _row(name: str, data: bytes) -> dict[str, Any]:
    row: dict[str, Any] = {"name": name, "data": base64.b64encode(data).decode(), "drawn": None, "fps": None}
    try:
        row["drawn"], row["fps"] = image_to_ansi_frames(data, WIDTH, HEIGHT // 2)
    except Exception:
        return row
    return row


def _jpegs() -> list[dict[str, Any]]:
    out = []
    for progressive, thinned in product((False, True), (0, 1, 2)):
        data = _saved(_picture(), "JPEG", progressive=progressive, subsampling=thinned)
        out.append(_row(f"JPEG, thinned {thinned}{', progressive' if progressive else ''}", data))
    out.append(_row("JPEG, grey", _saved(_picture("L"), "JPEG")))
    out.append(_row("JPEG, grey, progressive", _saved(_picture("L"), "JPEG", progressive=True)))
    out.append(_row("JPEG, restarts", _saved(_picture(), "JPEG", restart_marker_blocks=1)))
    out.append(_row("JPEG, colours as they are", _saved(_picture(), "JPEG", keep_rgb=True)))
    out.append(_row("JPEG, CMYK", _saved(_picture("CMYK"), "JPEG")))
    out.append(_row("JPEG, a comment", _saved(_picture(), "JPEG", comment=b"\xff\xd9\xff\xc0" * 20)))
    turned = Image.Exif()
    turned[274] = 6
    whole = _saved(_picture(), "JPEG", exif=turned)
    out.append(_row("JPEG, a turn", whole))
    out.append(_row("JPEG, something behind it", whole + b"\xff\xd8and more"))
    filled = whole.replace(b"\xff\xc0", b"\xff\xff\xff\xc0", 1)
    out.append(_row("JPEG, filled up before a marker", filled))
    out.append(_row("JPEG, without its end", whole[:-2]))
    out.append(_row("JPEG, half of its scan", whole[: (whole.index(b"\xff\xda") + len(whole)) // 2]))
    out.append(_row("JPEG, without a scan", whole[: whole.index(b"\xff\xda")]))
    out.append(_row("JPEG, without a size", whole[: whole.index(b"\xff\xc0")] + whole[whole.index(b"\xff\xda") :]))
    out.extend(_row(f"JPEG, the first {length} bytes", whole[:length]) for length in (3, 20))
    return out


def _chunk(name: bytes, body: bytes) -> bytes:
    return name + struct.pack("<I", len(body)) + body + b"\0" * (len(body) % 2)


def _riff(body: bytes) -> bytes:
    return b"RIFF" + struct.pack("<I", len(body) + 4) + b"WEBP" + body


def _three(value: int) -> bytes:
    return struct.pack("<I", value)[:3]


def _parts(image: Image.Image, **options: Any) -> bytes:
    """The parts of a WebP that hold its picture, without what is said of all of it."""
    data = _saved(image, "WEBP", exact=True, **options)[12:]
    out = b""
    while data:
        end = 8 + struct.unpack("<I", data[4:8])[0]
        end += end % 2
        out += data[:end] if data[:4] in (b"ALPH", b"VP8 ", b"VP8L") else b""
        data = data[end:]
    return out


def _moving(frames: list[Frame], delays: tuple[int, ...] = (100,), flags: int = 0x12, **options: Any) -> bytes:
    head = _chunk(b"VP8X", bytes((flags, 0, 0, 0)) + _three(WIDTH - 1) + _three(HEIGHT - 1))
    body = head + _chunk(b"ANIM", b"\x10\x20\x30\xff\0\0")
    for i, (left, top, image, blend, clear) in enumerate(frames):
        place = _three(left // 2) + _three(top // 2) + _three(image.width - 1) + _three(image.height - 1)
        said = place + _three(delays[i % len(delays)]) + bytes((blend | clear,))
        body += _chunk(b"ANMF", said + _parts(image, **options))
    return _riff(body)


def _webps() -> list[dict[str, Any]]:
    out = []
    for mode, lossless in product(("RGB", "RGBA"), (False, True)):
        data = _saved(_picture(mode), "WEBP", lossless=lossless)
        out.append(_row(f"WebP, {mode}{', without loss' if lossless else ''}", data))
    whole = _saved(_picture(), "WEBP", exif=b"Exif\0\0II*\0\x08\0\0\0\0\0\0\0\0\0", icc_profile=b"a profile")
    out.append(_row("WebP, a profile and more", whole))
    plain = _saved(_picture(), "WEBP")
    out.append(_row("WebP, something behind it", plain + b"more"))
    out.append(_row("WebP, an unknown part", _riff(_chunk(b"ABCD", b"odd") + plain[12:])))
    said = _chunk(b"VP8X", bytes(4) + _three(WIDTH - 1) + _three(HEIGHT))
    out.append(_row("WebP, another size than it says", _riff(said + plain[12:])))
    out.append(_row("WebP, without a picture", _riff(said)))
    for length in (12, 20, 30, len(plain) // 2, len(plain) - 1):
        out.append(_row(f"WebP, the first {length} of {len(plain)} bytes", plain[:length]))
    lossless = _saved(_picture(), "WEBP", lossless=True)
    for length in (22, 25, len(lossless) // 2):
        out.append(_row(f"WebP without loss, the first {length} bytes", lossless[:length]))
    return out


def _movies() -> list[dict[str, Any]]:
    out = []
    full = (WIDTH, HEIGHT)
    for mode, lossless in product(("RGB", "RGBA"), (False, True)):
        frames: list[Frame] = [(0, 0, _picture(mode, full, seed), OVER, KEEP) for seed in range(3)]
        name = f"moving WebP, {mode}{', without loss' if lossless else ''}"
        out.append(_row(name, _moving(frames, lossless=lossless)))
    for how in product((OVER, INSTEAD), (KEEP, CLEAR), repeat=2):
        frames = [
            (0, 0, _picture("RGBA", full, 1), how[0], how[1]),
            (4, 2, _picture("RGBA", (9, 7), 2), how[2], how[3]),
            (8, 6, _picture("RGBA", (10, 8), 3), OVER, KEEP),
            (0, 0, _picture("RGBA", (12, 14), 4), OVER, KEEP),
        ]
        words = [
            {OVER: "over", INSTEAD: "instead"}[blend] + (", cleared" if clear else "")
            for blend, clear in (how[:2], how[2:])
        ]
        out.append(_row(f"moving WebP, {', then '.join(words)}", _moving(frames, lossless=True)))
    small: list[Frame] = [
        (6, 4, _picture("RGBA", (5, 5), 1), OVER, CLEAR),
        (2, 2, _picture("RGBA", (11, 9), 2), OVER, KEEP),
        (0, 0, _picture("RGBA", full, 3), OVER, CLEAR),
        (0, 0, _picture("RGBA", full, 4), OVER, KEEP),
        (0, 0, _picture("RGB", full, 5), OVER, KEEP),
        (0, 0, _picture("RGBA", full, 6), INSTEAD, KEEP),
        (2, 8, _picture("RGB", (3, 3), 7), OVER, KEEP),
    ]
    out.append(_row("moving WebP, a small first frame", _moving(small, lossless=True)))
    out.append(_row("moving WebP, a small first frame, with loss", _moving(small)))
    out.append(_row("moving WebP, one frame", _moving(small[:1], lossless=True)))
    out.append(_row("moving WebP, no frames", _moving([])))
    out.append(_row("moving WebP, a frame outside", _moving([small[1], (10, 0, _picture("RGB", (9, 9)), OVER, KEEP)])))
    whole = _moving(small[:3], lossless=True)
    out.append(_row("moving WebP, cut in its last frame", whole[:-9]))
    return out


def main() -> None:
    rows = _jpegs() + _webps() + _movies()
    OUT.write_text(json.dumps({"width": WIDTH, "height": HEIGHT, "rows": rows}, indent=1) + "\n")


if __name__ == "__main__":
    main()
