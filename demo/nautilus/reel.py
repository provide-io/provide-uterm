# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Capture real pane pixels and export a self-contained, seekable incident film."""

import base64
import json
import subprocess
from pathlib import Path


def stamp(t):
    return f"00:{t // 240:02}:{t // 4 % 60:02}.{250 * (t % 4):03}"


class Reel:
    def __init__(self, path, case):
        self.path = path
        self.case = case
        self.tick = self.orders = self.attempt = 0
        self.fixed = False
        self.shots = []
        self.cues = []

    async def prepare(self, p, a, b):
        boxes = [await f.locator(".pane").bounding_box() for f in (a, b)]
        assert boxes[0]["y"] == boxes[1]["y"]
        self.clip = {"x": 0, "y": boxes[0]["y"], "width": 1600, "height": boxes[0]["height"]}
        assert self.clip["height"] == 430, "Update control zoom after a layout change"

    def caption(self, chapter, title, body):
        self.cues.append({"start": self.tick, "chapter": chapter, "title": title, "body": body})

    async def take(self, p, a, b, ticks):
        await p.wait_for_timeout(130 if ticks > 1 else 60)
        if self.path:
            states = [await f.locator("uterm-terminal").evaluate("t=>t.viewport()") for f in (a, b)]
            following = await b.locator(".shared-location button").last.get_attribute("aria-pressed") == "true"
            sharing = await a.locator(".shared-location button").first.get_attribute("aria-pressed") == "true"
            if following:
                assert states[0]["top"] == states[1]["top"], states
            image = await p.screenshot(clip=self.clip, animations="disabled")
            self.shots.append(
                {
                    "start": self.tick,
                    "states": states,
                    "following": following,
                    "sharing": sharing,
                    "fixed": self.fixed,
                    "orders": self.orders,
                    "attempt": self.attempt,
                    "image": base64.b64encode(image).decode(),
                }
            )
        self.tick += ticks

    async def finish(self, browser, video):
        data = {"case": self.case, "ticks": self.tick, "cues": self.cues, "shots": self.shots}
        template = Path(__file__).with_name("counter.html").read_text()
        html = template.replace("/*SHOT_DATA*/", json.dumps(data, separators=(",", ":")))
        self.path.with_suffix(".html").write_text(html)
        manifest = {**data, "shots": [{k: v for k, v in shot.items() if k != "image"} for shot in self.shots]}
        self.path.with_suffix(".json").write_text(json.dumps(manifest, indent=2))
        vtt = ["WEBVTT\n"]
        for cue, nxt in zip(self.cues, [*self.cues[1:], {"start": self.tick}], strict=True):
            vtt.append(f"{stamp(cue['start'])} --> {stamp(nxt['start'])}\n{cue['title']}\n{cue['body']}\n")
        self.path.with_suffix(".vtt").write_text("\n".join(vtt))
        if not video:
            return
        chapters = {}
        for cue in self.cues:
            title = cue["chapter"]
            if title[0].isdigit():
                chapters.setdefault(title, cue["start"])
        metadata = [";FFMETADATA1", "title=uterm - Lunch rush"]
        times = [*chapters.values(), self.tick]
        for i, title in enumerate(chapters):
            metadata.extend(
                [
                    "[CHAPTER]",
                    "TIMEBASE=1/1000",
                    f"START={times[i] * 250}",
                    f"END={times[i + 1] * 250}",
                    f"title={title}",
                ]
            )
        chapter_file = self.path.with_suffix(".ffmeta")
        chapter_file.write_text("\n".join(metadata) + "\n")
        page = await browser.new_page()
        await page.goto(self.path.with_suffix(".html").resolve().as_uri())
        await page.evaluate("window.ready")
        fps = 12
        cmd = [
            "ffmpeg",
            "-v",
            "error",
            "-y",
            "-f",
            "image2pipe",
            "-framerate",
            str(fps),
            "-i",
            "-",
            "-f",
            "ffmetadata",
            "-i",
            str(chapter_file),
            "-map",
            "0:v",
            "-map_chapters",
            "1",
            "-map_metadata",
            "1",
            "-c:v",
            "libx264",
            "-threads",
            "3",
            "-preset",
            "veryfast",
            "-crf",
            "16",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            str(self.path),
        ]
        with subprocess.Popen(cmd, stdin=subprocess.PIPE) as proc:
            for i in range(self.tick * fps // 4):
                frame = await page.evaluate("(time)=>window.frame(time)", i / fps)
                if frame:
                    jpeg = base64.b64decode(frame)
                proc.stdin.write(jpeg)
            proc.stdin.close()
            if proc.wait():
                raise RuntimeError("Video export failed")
