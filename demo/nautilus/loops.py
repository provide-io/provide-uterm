# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Original pixel loops. Run with Python and Pillow, no downloads or fonts."""

import base64
import json
import math
import sys
from pathlib import Path

from PIL import Image, ImageDraw

N = 32
MS = 100
W, H = 192, 120
# Five columns per glyph, from left to right. Bit 0 is the top pixel.
font = dict(
    zip(
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.!?/-:>+% ",
        [
            "7e1111117e",
            "7f49494936",
            "3e41414122",
            "7f4141221c",
            "7f49494941",
            "7f09090901",
            "3e4141497a",
            "7f0808087f",
            "00417f4100",
            "204040403f",
            "7f08142241",
            "7f40404040",
            "7f020c027f",
            "7f0408107f",
            "3e4141413e",
            "7f09090906",
            "3e4151215e",
            "7f09192946",
            "2649494932",
            "01017f0101",
            "3f4040403f",
            "1f2040201f",
            "7f2018207f",
            "6314081463",
            "0304780403",
            "6151494543",
            "3e5149453e",
            "00427f4000",
            "6251494946",
            "2241494936",
            "1814127f10",
            "2745454539",
            "3e49494932",
            "0171090503",
            "3649494936",
            "264949493e",
            "0060600000",
            "00005f0000",
            "0201510906",
            "6010080403",
            "0808080808",
            "0036360000",
            "0041221408",
            "08083e0808",
            "6313086463",
            "0000000000",
        ],
        strict=True,
    )
)
ink = "#0b0d22"
white = "#fff9e3"
mint = "#5bfaca"
pink = "#ff629b"
sun = "#ffda4b"
hot = "#ff633c"
blue = "#60caff"
lilac = "#be97ff"
navy = "#282650"
pal = [mint, sun, pink, blue, lilac, hot]
groups = [
    "Recursion",
    "On call",
    "Ship it",
    "Shared input",
    "Latency",
    "Almost done",
    "Version control",
    "One more split",
]
names = [
    "VNC IN VNC",
    "MOUSE CHASE",
    "SHELL GAME",
    "ASK THE DUCK",
    "ALL GOOD",
    "MORE COFFEE",
    "KEYBOARD CAT",
    "EIGHT HANDS",
    "SHIP THE BUG",
    "MY TURN",
    "DENIED",
    "PING PONG",
    "I SEE YOU",
    "SENDING...",
    "LAG DETECTED",
    "STILL LOADING",
    "99% COMPLETE",
    "HIT THE CORNER",
    "JUST ONE FORK",
    "MERGE CONFLICT",
    "GREEN BUILD",
    "STACK OVERFLOW",
    "ZOOM ENHANCE",
    "EXIT VNC",
]


def frame(index, f):
    t = f / N
    a = t * math.tau
    s, c = math.sin(a), math.cos(a)
    b = round(4 * s)
    col = pal[index % 6]
    bg = ["#142248", "#312051", "#072f38", "#12383b", "#361a33", "#241d48"][index % 6]
    im = Image.new("RGB", (W, H), bg)
    d = ImageDraw.Draw(im)

    def box(x, y, w, h, color, edge=None, r=0):
        x, y = round(x), round(y)
        d.rounded_rectangle((x, y, x + round(w) - 1, y + round(h) - 1), r, color, edge, 2)

    def dot(x, y, r, color, edge=None, ry=None):
        x, y = round(x), round(y)
        v = ry or r
        d.ellipse((x - r, y - v, x + r, y + v), color, edge, 2)

    def line(points, color=ink, k=3):
        d.line([(round(x), round(y)) for x, y in points], color, k, joint="curve")

    def poly(points, color, edge=ink):
        d.polygon([(round(x), round(y)) for x, y in points], color)
        if edge:
            line([*points, points[0]], edge, 2)

    def text(txt, x, y, color=white, z=2):
        x = round(x - (len(txt) * 6 - 1) * z / 2)
        for ch in txt:
            for i, num in enumerate(bytes.fromhex(font[ch])):
                for j in range(7):
                    if num & (1 << j):
                        box(x + i * z, y + j * z, z, z, color)
            x += 6 * z

    def spark(x, y, r, color=white):
        line([(x - r, y), (x + r, y)], color, 2)
        line([(x, y - r), (x, y + r)], color, 2)

    def arrow(x, y, color=white, k=1):
        poly(
            [(x + xx * k, y + yy * k) for xx, yy in [(0, 0), (1, 23), (7, 17), (13, 28), (18, 25), (12, 14), (21, 14)]],
            color,
        )

    def eyes(x, y, spread=12):
        for dx in (-spread, spread):
            dot(x + dx, y, 6, white, ink)
            dot(x + dx + round(2 * c), y + 1, 2, ink)

    def window(x, y, w, h, color):
        box(x + 3, y + 4, w, h, ink, r=3)
        box(x, y, w, h, navy, color, 3)
        box(x, y, w, max(3, h * 0.16), color, r=1)
        if w > 35:
            for p in range(3):
                dot(x + 5 + p * 6, y + h * 0.08, 1, ink)

    def burst(x, y, r, color):
        for i in range(10):
            ang = a * 0.5 + math.tau * i / 10
            line([(x + rr * math.cos(ang), y + rr * math.sin(ang)) for rr in (r, r + 7)], color, 2)

    for j in range(17):
        x = (j * 77 + round(12 * s)) % 192
        y = (j * j * 13 + 7) % 93
        if j % 4 == 0:
            spark(x, y, 2 + int((j + f) % 12 < 5), col)
        else:
            box(x, y, 2, 2, "#827aac")
    if index == 0:
        for j in range(6):
            k = 1.62 ** (t - j)
            w, h = round(134 * k), round(81 * k)
            window(96 - w // 2, 49 - h // 2, w, h, [mint, blue, lilac][(j - f // N) % 3])
        arrow(59 + 19 * c, 36 + 13 * s, sun)
    elif index == 1:
        for i in range(7):
            u = a - i * math.tau / 7
            arrow(87 + 63 * math.cos(u), 33 + 31 * math.sin(u), pal[i % 6] if i else white, 0.85)
        text("?!", 96, 41)
    elif index == 2:
        for i in range(4):
            line([(122 + i * 9 + b, 53), (120 + i * 10 + b, 23 - i % 2 * 6)], mint)
            dot(120 + i * 10 + b, 23 - i % 2 * 6, 5, white, ink)
            dot(122 + i * 10 + b, 22 - i % 2 * 6, 2, ink)
        box(27 + b, 52, 136, 31, mint, ink, 15)
        line([(136 + b, 67), (141 + b, 71), (146 + b, 66)])
        dot(79 + b, 44, 37, lilac, ink)
        line(
            [
                (79 + b + u * 0.215 * math.cos(u * 0.08 + a), 44 + u * 0.215 * math.sin(u * 0.08 + a))
                for u in range(150)
            ],
            navy,
            5,
        )
        for j in range(3):
            box(27 + j * 20 - b, 85, 12, 3, mint)
    elif index == 3:
        for j in range(3):
            dot(39 + j * 19, 32 - j * 8 + b, 4 + j, blue, white)
        dot(92, 60 + b, 43, sun, ink, 24)
        poly([(58, 51 + b), (33, 36 + b), (50, 67 + b), (70, 71 + b)], sun)
        dot(114, 37 + b, 25, sun, ink)
        dot(121, 31 + b, 6, ink)
        dot(123, 29 + b, 2, white)
        box(131, 38 + b, 26, 10, hot, ink, 4)
        box(133, 44 + b + abs(b), 20, 7, hot, ink, 3)
        line([(70, 57 + b), (84, 66 + b), (101, 61 + b)], "#dd8626")
        for j in range(3):
            box(40 + j * 44 - b, 86 + j % 2 * 4, 35, 3, blue)
        text("?", 159, 14 - b, white, 3)
    elif index == 4:
        for j in range(10):
            x = 20 + j * 17
            y = 25 + 15 * math.sin(a * 2 + j * 3)
            poly([(x - 14, 90), (x + 5 * b, y), (x + 16, 90)], hot, None)
            poly([(x - 8, 90), (x - b, y + 23), (x + 9, 90)], sun, None)
        box(58, 20 + b, 76, 59, white, ink, 5)
        box(64, 26 + b, 64, 44, navy, r=3)
        eyes(96, 43 + b)
        line([(86, 55 + b), (96, 60 + b), (106, 55 + b)], mint, 3)
        box(90, 80 + b, 12, 6, white)
        box(74, 85 + b, 44, 4, white)
    elif index == 5:
        dot(96, 84, 56, ink, ry=6)
        for i in range(3):
            line([(71 + i * 21 + 4 * math.sin(a * 2 + j / 5 + i), 7 + j) for j in range(22)], white, 3)
        dot(129, 52, 18, white, ink)
        dot(129, 52, 11, bg)
        box(53, 30, 79, 53, white, ink, 12)
        dot(92, 32, 39, white, ink, 7)
        dot(92, 32, 34, "#723536", ry=4)
        eyes(93, 53, 17)
        line([(84, 68), (92, 64 + b), (100, 68)])
        for j in range(3):
            box(164 + j * 6, 70 - 8 * j, 4, 5 + j * 6 + b, sun)
    elif index in [6, 7]:
        if index == 6:
            for q in [-1, 1]:
                poly([(96 + q * 42, 37 + b), (96 + q * 39, 4 + b), (96 + q * 13, 23 + b)], sun)
            box(53, 18 + b, 86, 50, sun, ink, 21)
            eyes(96, 38 + b, 20)
            for q in [-1, 1]:
                line([(96, 46 + b), (96 + 5 * q, 51 + b), (96 + 10 * q, 47 + b)])
                for yy in [40, 48]:
                    line([(96 + q * 33, yy + b), (96 + q * 56, yy + b + yy - 44)], white, 2)
        else:
            dot(96, 37 + b, 31, pink, ink)
            eyes(96, 33 + b)
            dot(96, 48 + b, 5, ink)
        box(18, 67, 156, 24, navy, ink, 3)
        for j in range(16):
            box(23 + j * 9, 70, 7, 15, white)
            box(23 + j * 9, 80, 7, 5, pal[(j + f // 2) % 6])
        for j in range(2 if index == 6 else 8):
            x = 70 + 52 * j if index == 6 else 27 + j * 20
            y = 66 + round(8 * math.sin(4 * a + j * 2.7))
            color = sun if index == 6 else pink
            line([(96 + (x - 96) * 0.45, 57 + b), (x, 52), (x, y)], color, 9)
            dot(x, y, 8, color, ink)
    elif index == 8:
        for j in range(9):
            box((j * 43 - 4 * f) % 192, j * 11, 18, 2, blue)
        box(38, 64 + b, 117, 14, hot, ink)
        poly([(24, 61 + b), (164, 61 + b), (143, 83 + b), (49, 83 + b)], sun)
        for q in [-1, 1]:
            for j in range(3):
                line([(96 + q * 14, 34 + j * 9 + b), (96 + q * 32, 26 + j * 11 + b * (-1) ** j)])
            line([(96 + q * 5, 25 + b), (96 + q * 16, 10 + b)])
        dot(96, 41 + b, 23, mint, ink)
        eyes(96, 36 + b)
        line([(90, 49 + b), (96, 53 + b), (102, 49 + b)])
        for j in range(7):
            dot(j * 32, 92 + round(3 * math.sin(a + j)), 18, blue, ry=8)
    elif index == 9:
        for j in range(3):
            x = 39 + j * 57
            box(x - 23, 27, 46, 37, navy, pal[j], 5)
            text(str(j + 1), x, 36, pal[j], 3)
            arrow(x - 7, 51 + round(14 * (1 - math.cos(a - j * 2.09)) / 2), pal[j])
        x = 96 - 55 * c
        box(x - 19, 14, 38, 9, sun, ink, 4)
    elif index == 10:
        window(32, 9, 128, 74, mint)
        text("ADMIN?", 96, 40)
        arrow(100 + 17 * c, 63 + b, sun)
        if f >= 10:
            box(41, 30 + b, 110, 39, hot, ink, 4)
            text("403", 96, 37 + b, white, 4)
            burst(96, 49, 54, hot)
    elif index == 11:
        for i in range(8):
            box(95, i * 12, 2, 7, white)
        for j in range(2):
            box(19 + 147 * j, 32 + round(21 * s * (1 - 2 * j)), 7, 33, [pink, mint][j], r=2)
        x = 96 + 64 * (1 - 4 * abs(t - 0.5))
        y = 47 + 27 * math.sin(a * 1 + 0.35)
        for j in range(5):
            dot(x - j * 4 * (1 if t < 0.5 else -1), y - j, 6 - j, [sun, hot, pink, blue, mint][j])
    elif index == 12:
        poly([(14, 45), (43, 18), (96, 9), (147, 18), (178, 45), (147, 74), (96, 83), (43, 74)], white)
        x = 96 + 37 * c
        dot(x, 45, 28, mint, ink)
        dot(x, 45, 19, ink)
        window(x - 12, 36, 24, 17, blue)
        dot(x - 9, 32, 5, white)
        if f in (23, 24, 25):
            h = 33 if f == 24 else 20
            box(12, 6, 168, h, bg)
            box(12, 85 - h, 168, h, bg)
        arrow(89 + 63 * c, 47 + 19 * s, pink, 0.75)
    elif index == 13:
        for j in range(6):
            box((j * 43 - 6 * f) % 192, 18 + j * 12, 22, 2, blue)
        for q in [-1, 1]:
            x = 96 + 35 * q
            poly([(x, 47 + b), (x + q * 46, 26 - 18 * s), (x + q * 30, 47), (x + q * 33, 54), (x, 62 + b)], white)
        box(56, 24 + b, 80, 51, sun, ink, 3)
        line([(56, 24 + b), (96, 54 + b), (134, 24 + b)])
        dot(96, 52 + b, 7, hot, ink)
        text("1", 96, 49 + b, white, 1)
    elif index == 14:
        for j in reversed(range(6)):
            u = a - j * 0.23
            arrow(82 + 55 * math.cos(u), 31 + 26 * math.sin(2 * u), pal[j] if j else white, 1.4)
        box(5, 6, 65, 18, ink)
        text("900MS", 37, 8, hot)
    elif index == 15:
        for j in range(16):
            u = a + math.tau * j / 16
            dot(96 + 34 * math.cos(u), 46 + 34 * math.sin(u), j // 3 + 2, pal[j // 3])
        eyes(96, 43, 9)
        dot(96, 56, 4, white)
    elif index == 16:
        text("99%", 96, 13, white, 5)
        box(16, 56, 160, 24, ink, white, 3)
        for j in range(18):
            box(22 + 8 * j, 61, 6, 14, mint if (j - f) % 6 else white)
        arrow(150 + b, 66, sun, 0.8)
    elif index == 17:
        box(10, 6, 172, 82, ink, col, 5)
        x = 16 + 102 * abs(2 * t - 1)
        y = 12 + 43 * abs(4 * t % 2 - 1)
        box(x, y, 57, 27, pal[f // 8], r=4)
        text("VNC", x + 29, y + 3, ink, 3)
        if f in (0, 1, 15, 16, 17, 31):
            burst(x + 28, y + 13, 37, white)
    elif index == 18:
        for j in range(5):
            x = 24 + 36 * j
            y = 24 + 9 * math.sin(a + 2 * j)
            line([(96, 80), (96, 65), (x, 45), (x, y)], pal[j], 4)
            dot(x, y, 10, pal[j], ink)
            text(str(j + 1), x, y - 4, ink, 1)
        dot(96, 80, 9, white, ink)
    elif index == 19:
        for q in [-1, 1]:
            x = 96 + q * (61 - 14 * s)
            color = blue if q < 0 else pink
            line([(x, 74), (x - q * 57, 20)], ink, 14)
            line([(x, 74), (x - q * 57, 20)], color, 9)
            line([(x + q * 1, 48), (x - q * 29, 79)], sun, 7)
            line([(x, 74), (x + q * 10, 86)], white, 6)
        if s > 0:
            burst(96, 26 + 14 * s, 14, white)
        text("VS", 96, 66, sun)
    elif index == 20:
        for j in range(8):
            box((j * 57) % 189, (j * 37 + 6 * f) % 96, 2, 10, white)
        for q in [-1, 1]:
            poly([(96, 30 + b), (96 + q * 30, 60 + b), (96 + q * 30, 74 + b), (96, 61 + b)], hot)
        poly([(85, 65 + b), (96, 91 - abs(6 * c)), (107, 65 + b)], sun)
        poly([(96, 5 + b), (113, 25 + b), (113, 64 + b), (79, 64 + b), (79, 25 + b)], white)
        dot(96, 39 + b, 13, mint, ink)
        line([(89, 39 + b), (94, 44 + b), (103, 33 + b)])
    elif index == 21:
        for j in range(8):
            u = (j + t) % 8
            x = 39 + 17 * math.sin(u * 0.8 + a)
            y = 85 - u * 12
            window(x, y, 112, 36, pal[j % 6])
        text("HELP", 96, 52, white, 3)
    elif index == 22:
        for j in range(5):
            text("VNC VNC VNC VNC", 96, 3 + j * 18, "#77599d")
        x = 87 + 35 * c
        y = 41 + 7 * s
        line([(x + 18, y + 20), (x + 48, y + 48)], ink, 14)
        line([(x + 18, y + 20), (x + 48, y + 48)], sun, 8)
        dot(x, y, 33, mint, ink)
        dot(x, y, 28, navy)
        text("VNC", x, y - 10, mint, 3)
    elif index == 23:
        window(20, 5, 152, 82, blue)
        window(38, 23, 116, 55, mint)
        box(57, 39, 78, 30, hot, ink, 3)
        text("EXIT", 96, 47)
        arrow(105 + 20 * c, 51 + 8 * s)
        if f >= 14:
            window(39, 16, 114, 68, pink)
            text("VNC", 96, 37, sun, 4)
            arrow(129, 54 + b)
    box(0, 96, 192, 24, ink)
    box(0, 96, 192, 2, navy)
    box(0, 96, 6 * (f + 1), 2, col)
    text(names[index], 96, 102, white)
    return im


def save(images, path, delay=MS):
    images[0].save(path, save_all=True, append_images=images[1:], duration=delay, loop=0, disposal=1, optimize=True)


def build(root):
    root.mkdir(parents=True, exist_ok=True)
    scenes = []
    reels = [[], [], []]
    sheet = Image.new("RGB", (4 * 200 + 8, 6 * 128 + 8), ink)
    for i, name in enumerate(names):
        frames = [frame(i, j) for j in range(N)]
        sheet.paste(frames[17 if i in (10, 23) else 6], (8 + i % 4 * 200, 8 + i // 4 * 128))
        fname = f"{i + 1:02d}-" + name.lower().replace(" ", "-").replace("%", "").replace(".", "") + ".gif"
        scenes.append(fname)
        save([img.resize((576, 360), Image.Resampling.NEAREST) for img in frames], root / fname)
        reels[i % 3].extend(frames)
    for i, reel in enumerate(reels):
        save(reel, root / f"reel-{i + 1}.gif")
        strip = Image.new("RGB", (W * 8, H * 32))
        for j, im in enumerate(reel):
            strip.paste(im, (j % 8 * W, j // 8 * H))
        strip.save(root / f"frames-{i + 1}.png")
    sheet.save(root / "contact.png")
    (root / "scenes.json").write_text(json.dumps({"scenes": scenes, "labels": names, "sets": groups}, indent=2) + "\n")


if __name__ == "__main__":
    dest = Path(sys.argv[1])
    build(dest / "gifs")
    html = Path(__file__).with_name("show.html").read_text()
    catalog = json.loads((dest / "gifs/scenes.json").read_text())
    catalog["files"] = {
        p.name: f"data:image/{p.suffix[1:]};base64," + base64.b64encode(p.read_bytes()).decode()
        for p in sorted((dest / "gifs").iterdir())
        if p.name in catalog["scenes"] or p.name in {"frames-1.png", "frames-2.png", "frames-3.png"}
    }
    manifest = json.dumps(catalog)
    (dest / "index.html").write_text(html.replace("__MANIFEST__", manifest))
