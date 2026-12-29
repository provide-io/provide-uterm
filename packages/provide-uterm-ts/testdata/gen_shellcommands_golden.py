#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Generate the differential golden corpus for `fetch`, `render` and `cast`.

A row is a line typed at the shell, the pages of a web server that it may ask,
what the server was asked, and what the shell wrote. `{base}` stands for the
server's `http://127.0.0.1:PORT`, in the line, in the pages and in what was
asked for. A page is not there (404, `nothing here`) unless a row has it.

**A command asks http and https, and nothing else**, a redirect included. It
says the same of a file that exists and of one that does not.

**No command evaluates code**: `py` is a word that nobody defined.

**A number out of measure is an error line**, and nothing is asked for it.

**A recording is cut into slots of 1/fps seconds** between newlines only, and an
event that is out of order, before the start, or at no time at all neither
stops the command nor moves another event.

**A picture of a GIF is drawn over what its screen shows**, and may cover a part
of it only; its disposal says what becomes of that part before the next one. The
rows are as large as the screen, so that no filter changes a colour.

**The limits** are in `limits`: the length of a file, the frames of a recording
and of an animation, the size of a picture and the time that each may take.

Usage (from the repository root)::

    uv run python packages/provide-uterm-ts/testdata/gen_shellcommands_golden.py
"""

from __future__ import annotations

import asyncio
import base64
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

from provide.uterm.render import image
from provide.uterm.shell import _http
from provide.uterm.shell.commands import AnimatedResult, CommandDispatcher, _flags, cast

OUT = Path(__file__).with_name("shellcommands_golden.json")

Page = dict[str, Any]


def page(body: bytes | str = b"", status: int = 200, location: str | None = None) -> Page:
    """What the server answers at one path."""
    data = body.encode() if isinstance(body, str) else body
    return {"status": status, "location": location, "body_base64": base64.b64encode(data).decode()}


def recording(*lines: Any, header: Any = None) -> str:
    """An asciicast; a line that is a string is written as it is."""
    head = {"version": 2, "width": 80, "height": 24} if header is None else header
    return "\n".join(line if isinstance(line, str) else json.dumps(line) for line in (head, *lines)) + "\n"


# Four by four pixels, all red; and the same in two frames, red and blue, of
# 100 ms each. Not drawn here: a new version of Pillow would write other bytes.
RED_PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEUlEQVR4nGP8z4AATEhsPBwAM9EBBzDn4UwAAAAASUVORK5CYII="
)
RED_BLUE_GIF = base64.b64decode(
    "R0lGODlhBAAEAIEAAP8AAAAAAAAAAAAAACH5BAAKAAAALAAAAAAEAAQAAAgJAAEIHEiwIICAACH5BAEKAAEALAAAAAAEAAQAgQAA"
    "/wAAAAAAAAAAAAgJAAEIHEiwIICAADs="
)


# The colours of the animations below; the screen's own is GREEN.
RED, GREEN, BLUE, GREY = (250, 0, 0), (0, 200, 0), (0, 0, 250), (90, 90, 90)
COLORS = (RED, GREEN, BLUE, GREY)


def picture(
    place: tuple[int, int, int, int],
    pixels: str,
    disposal: int = 0,
    hidden: int | None = None,
    colors: tuple[tuple[int, int, int], ...] = (),
) -> bytes:
    """A picture of a GIF at x, y, width and height: a digit is the colour of a pixel.

    The pixels of the colour `hidden` are not drawn; `colors` are the picture's own.
    """
    control = bytes([0x21, 0xF9, 4, disposal << 2 | (hidden is not None), 10, 0, hidden or 0, 0])
    head = b"," + b"".join(n.to_bytes(2, "little") for n in place) + bytes([0x81 if colors else 0])
    # Codes of three bits, which stay so if the table is cleared every two pixels.
    codes = [code for i in range(0, len(pixels), 2) for code in (4, *map(int, pixels[i : i + 2]))] + [5]
    packed = sum(code << 3 * i for i, code in enumerate(codes)).to_bytes((3 * len(codes) + 7) // 8, "little")
    return control + head + bytes(sum(colors, ())) + bytes([2, len(packed)]) + packed + b"\0"


def gif(*pictures: bytes) -> bytes:
    """An animation on a screen of four by four pixels."""
    return b"GIF89a" + bytes([4, 0, 4, 0, 0x81, 1, 0]) + bytes(sum(COLORS, ())) + b"".join(pictures) + b";"


PLAIN = recording([0.0, "o", "hello"], [0.5, "o", "world"])

#: (name, line, pages)
Case = tuple[str, str, dict[str, Page]]


def _urls() -> list[Case]:
    cases: list[Case] = []
    for command in ("fetch", "render", "cast"):
        cases += [
            (f"{command}: {name}", f"{command} {url}", {})
            for name, url in (
                ("a file that exists", "file:///etc/hosts"),
                ("a file that does not exist", "file:///no/such/file"),
                ("a file, in capitals", "FILE:///etc/passwd"),
                ("ftp", "ftp://127.0.0.1/x"),
                ("a data URL", "data:text/plain,x"),
                ("no scheme", "127.0.0.1/x"),
                ("a path", "/etc/passwd"),
            )
        ]
        cases += [
            (
                f"{command}: a redirect to a file",
                f"{command} {{base}}/x",
                {"/x": page(status=302, location="file:///")},
            ),
            (
                f"{command}: a redirect to ftp",
                f"{command} {{base}}/x",
                {"/x": page(status=302, location="ftp://127.0.0.1/x")},
            ),
        ]
    return cases


def _fetches() -> list[Case]:
    cases: list[Case] = [
        ("no url", "fetch", {}),
        ("a method and no url", "fetch -X POST", {}),
        ("a page", "fetch {base}/x", {"/x": page("two\nlines")}),
        ("a body", "fetch -X put {base}/x some  text", {"/x": page("taken")}),
        ("an error page", "fetch {base}/missing", {}),
        ("a fault of the server", "fetch {base}/x", {"/x": page("sorry", 500)}),
        ("as long as is shown", "fetch {base}/x", {"/x": page("x" * 800)}),
        ("longer than is shown", "fetch {base}/x", {"/x": page("x" * 801)}),
        ("a method that is none", "fetch -X a/b {base}/x", {"/x": page("never asked")}),
        ("a redirect to nowhere", "fetch {base}/x", {"/x": page("lost", 302)}),
        ("redirects without end", "fetch {base}/x", {"/x": page(status=302, location="/x")}),
        ("a redirect by a whole url", "fetch {base}/x", {"/x": page(status=301, location="{base}/y"), "/y": page("y")}),
        ("a relative redirect", "fetch {base}/a/x", {"/a/x": page(status=302, location="y"), "/a/y": page("y")}),
    ]
    for status in (301, 302, 303, 307, 308):
        for method in ("GET", "POST", "PUT"):
            body = "" if method == "GET" else " text"
            cases.append(
                (
                    f"a {method} with a redirect {status}",
                    f"fetch -X {method} {{base}}/x{body}",
                    {"/x": page(status=status, location="/y"), "/y": page("there")},
                )
            )
    return cases


NO_SIZES = ("x", "0", "-1", "+5", "1.5", "1_0", "1e2", "99999999999999999999")
NO_SPEEDS = ("x", "0", "0.0", "-1", "+5", "nan", "inf", "1e2", "0x1p3", "1_0", ".", "1000.1")


def _flag_cases() -> list[Case]:
    seen = {"/x": page("never asked")}
    return [
        *(
            (f"render {flag} {value}", f"render {flag} {value} {{base}}/x", seen)
            for flag, over in (("--cols", "1001"), ("--rows", "501"))
            for value in (*NO_SIZES, over)
        ),
        *(
            (f"{command} --fps {value}", f"{command} --fps {value} {{base}}/x", seen)
            for command in ("render", "cast")
            for value in NO_SPEEDS
        ),
        ("a flag without its number", "cast {base}/x --fps", seen),
        ("a flag that is none", "render --fast {base}/x", seen),
        ("the first number that is wrong is named", "render --cols 0 --rows 0 {base}/x", seen),
    ]


def _recordings() -> list[Case]:
    def case(name: str, body: str, flags: str = "--fps 10") -> Case:
        return (name, f"cast {flags} {{base}}/x".replace("  ", " "), {"/x": page(body)})

    return [
        ("a recording that is missing", "cast {base}/x", {}),
        ("a recording with a status of its own", "cast {base}/x", {"/x": page(PLAIN, 599)}),
        case("the default speed", PLAIN, ""),
        case("a loop", PLAIN, "--loop --fps 2"),
        case("the greatest speed", recording([0, "o", "a"], [0.002, "o", "b"]), "--fps 1000"),
        case("a speed below one", recording([0, "o", "a"], [4, "o", "b"]), "--fps .5"),
        case("nothing", ""),
        case("blank lines only", "\n \n"),
        case("another version", recording(header={"version": 3})),
        case("no version", recording(header={})),
        case("a header that is no object", recording(header=[2])),
        case("no events", recording()),
        case("input only", recording([0, "i", "typed"])),
        case("output of nothing", recording([0, "o", ""])),
        case("lines that are no events", recording("BROKEN", {"a": 1}, [0, "o"], [0, "o", "a"])),
        case("a silence at the start", recording([1, "o", "a"], [1.25, "o", "b"])),
        case("an event before the start", recording([-5, "o", "a"], [0.125, "o", "b"])),
        case("an event after the last", recording([9, "o", "late"], [0, "o", "a"], [0.125, "o", "b"])),
        case("an event at NaN", recording('[NaN, "o", "never"]', [0, "o", "a"])),
        case("an event at infinity", recording([0, "o", "a"], '[Infinity, "o", "never"]')),
        case("an event at a time beyond a float", recording([0, "o", "a"], f'[1{"0" * 400}, "o", "never"]')),
        case("an event at a time that is text", recording(["0.125", "o", "a"], ["x", "o", "never"])),
        case("other line separators in an event", recording('[0, "o", "a\u2028b\u2029c\u0085d"]')),
        case("too long", recording([0, "o", "a"], [100_000, "o", "b"])),
        case("far too long", recording([0, "o", "a"], [1e300, "o", "b"])),
    ]


def _compositions() -> list[tuple[str, bytes]]:
    """Animations whose pictures cover a part of the screen."""
    whole, middle, corner = (0, 0, 4, 4), (1, 1, 2, 2), (0, 0, 1, 1)
    red, last = picture(whole, "0" * 16), picture(corner, "3")
    # Red, and nothing in the first column.
    open_red = picture(whole, "1000" * 4, hidden=1)
    return [
        ("a part stays", gif(red, picture(middle, "2222"), last)),
        ("a part that is to stay", gif(red, picture(middle, "2222", 1), last)),
        ("a part gives way to nothing", gif(open_red, picture(middle, "2322", 2, 3), last)),
        ("a part gives way to the screen's colour", gif(red, picture(middle, "2222", 2), last)),
        ("a part gives way on a screen that is full", gif(red, picture(middle, "2322", 2, 3), last)),
        ("a part gives way to what was there", gif(red, picture(middle, "2222", 3), last)),
        ("a part gives way to what was there, twice", gif(red, *[picture(middle, n * 4, 3) for n in "23"], last)),
        ("the first picture gives way to nothing", gif(picture(whole, "1000" * 4, 2, 1), last)),
        ("the first picture gives way to what was there", gif(picture(whole, "1000" * 4, 3, 1), last)),
        ("the first picture is full and was all there was", gif(picture(whole, "0" * 16, 3), last)),
        ("the first picture gives way to the screen's colour", gif(picture(middle, "2222", 2), last)),
        ("a disposal holds until another is said", gif(red, picture(middle, "2222", 3), picture(corner, "2"), last)),
        ("pixels that are not drawn", gif(red, picture(middle, "2112", hidden=1), last)),
        ("colours of its own", gif(red, picture(middle, "0123", colors=(BLUE, GREY, RED, GREEN)), last)),
        ("the first picture is a part", gif(picture(middle, "2222"), last)),
        ("the first picture is a part, with nothing around", gif(picture(middle, "2122", hidden=1), last)),
        ("one picture that is a part", gif(picture(middle, "2222"))),
        ("one picture that is a part, with nothing around", gif(picture(middle, "2122", hidden=1))),
    ]


def _pictures() -> list[Case]:
    def case(name: str, body: bytes, flags: str = "--cols 2 --rows 1") -> Case:
        return (name, f"render {flags} {{base}}/x", {"/x": page(body)})

    return [
        ("a picture that is missing", "render {base}/x", {}),
        case("a picture", RED_PNG),
        case("a picture with a speed", RED_PNG, "--cols 2 --rows 1 --fps 5"),
        case("an animation", RED_BLUE_GIF),
        case("an animation with a speed and a loop", RED_BLUE_GIF, "--cols 1 --rows 1 --fps 0.5 --loop"),
        case("a picture larger than its screen", gif(picture((0, 0, 5, 4), "0" * 20))),
        case("a picture beside its screen", gif(picture((4, 0, 1, 1), "0"))),
        case("the second picture is outside", gif(picture((0, 0, 4, 4), "0" * 16), picture((0, 0, 60_000, 1), "0"))),
        *(case(name, body, "--cols 4 --rows 2") for name, body in _compositions()),
    ]


def _unknown() -> list[Case]:
    """Nothing typed is evaluated as code: there was a ``py`` once."""
    return [("code", "py 1 + 1", {}), ("asking about code", "help py", {})]


SECTIONS = {
    "unknown": _unknown,
    "urls": _urls,
    "fetch": _fetches,
    "flags": _flag_cases,
    "cast": _recordings,
    "render": _pictures,
}


class _Server(ThreadingHTTPServer):
    daemon_threads = True
    base = ""
    pages: dict[str, Page]
    asked: list[dict[str, str]]


class _Handler(BaseHTTPRequestHandler):
    server: _Server

    def _answer(self) -> None:
        sent = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
        self.server.asked.append({"method": self.command, "path": self.path, "body": sent})
        found = self.server.pages.get(self.path) or page("nothing here", 404)
        body = base64.b64decode(found["body_base64"])
        self.send_response(found["status"])
        self.send_header("Content-Length", str(len(body)))
        if found["location"] is not None:
            self.send_header("Location", found["location"].replace("{base}", self.server.base))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = do_PUT = _answer  # noqa: N815

    def log_message(self, *_args: Any) -> None:
        """Say nothing."""


def _row(server: _Server, name: str, line: str, pages: dict[str, Page]) -> dict[str, Any]:
    server.pages, server.asked = pages, []
    result = asyncio.run(CommandDispatcher({}).dispatch(line.replace("{base}", server.base)))
    animation = isinstance(result, AnimatedResult)
    return {
        "name": name,
        "line": line,
        "pages": pages,
        "asked": server.asked,
        "output": None if animation else "".join(result),
        "animation": {"frames": result.frames, "fps": result.fps, "loop": result.loop} if animation else None,
    }


def _build() -> dict[str, Any]:
    """Every row, asked of a server on a free port."""
    server = _Server(("127.0.0.1", 0), _Handler)
    server.base = f"http://127.0.0.1:{server.server_port}"
    threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
    try:
        corpus: dict[str, Any] = {
            section: [_row(server, *case) for case in cases()] for section, cases in SECTIONS.items()
        }
    finally:
        server.shutdown()
        server.server_close()
    corpus["limits"] = {
        "download_bytes": _http.MAX_DOWNLOAD_BYTES,
        "redirects": _http.MAX_REDIRECTS,
        "fetch_timeout_s": _http.FETCH_TIMEOUT_S,
        "media_timeout_s": _http.MEDIA_TIMEOUT_S,
        "fps": _flags.MAX_FPS,
        "cols": image.MAX_COLS,
        "rows": image.MAX_ROWS,
        "recording_frames": cast.MAX_FRAMES,
        "animation_frames": image.MAX_FRAMES,
        "animation_pixels": image.MAX_PIXELS,
        "animation_output_chars": image.MAX_OUTPUT_CHARS,
    }
    return corpus


def main() -> int:
    """Write the golden corpus and report what it covers."""
    corpus = _build()
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({sum(len(corpus[section]) for section in SECTIONS)} lines)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
