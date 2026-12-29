# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Compare two independent renders of one seed with a third variation."""

import hashlib
import json
import subprocess
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright


def verify(files):
    assert len(files) == 3, "Pass the original, repeat and variant .mp4 files"
    manifests = [json.loads(f.with_suffix(".json").read_text()) for f in files]
    a, b, c = manifests
    assert a == b and a["case"]["seed"] != c["case"]["seed"]

    def structure(m):
        return [(x["start"], x["orders"], x["fixed"], x["following"], x["sharing"]) for x in m["shots"]]

    assert structure(a) == structure(c)
    assert [x["states"] for x in a["shots"]] != [x["states"] for x in c["shots"]]
    assert a["ticks"] == c["ticks"] == 568
    result = {
        "cases": [x["case"] for x in manifests],
        "shots": len(a["shots"]),
        "seconds": a["ticks"] / 4,
        "hashes": {},
    }
    for ext in (".json", ".vtt", ".html", ".mp4"):
        hashes = [hashlib.sha256(f.with_suffix(ext).read_bytes()).hexdigest() for f in files]
        assert hashes[0] == hashes[1] != hashes[2], (ext, hashes)
        result["hashes"][ext] = hashes
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        result["chromium"] = browser.version
        for src in (files[0], files[2]):
            info = json.loads(
                subprocess.check_output(
                    [
                        "ffprobe",
                        "-v",
                        "error",
                        "-show_entries",
                        "format=duration:chapter=start_time:stream=codec_type,nb_frames",
                        "-of",
                        "json",
                        str(src),
                    ]
                )
            )
            assert float(info["format"]["duration"]) == 142 and len(info["chapters"]) == 6
            assert int(next(x["nb_frames"] for x in info["streams"] if x["codec_type"] == "video")) == 1704
            page = browser.new_page()
            errors = []
            page.on("pageerror", lambda e, bucket=errors: bucket.append(str(e)))
            page.goto(src.with_suffix(".html").resolve().as_uri())
            page.evaluate("window.ready")
            assert page.locator("option").count() == 7
            page.select_option("select", index=4)
            assert page.locator("input").input_value() == "68"
            page.click("#next")
            assert float(page.locator("input").input_value()) > 68
            page.click("#prev")
            assert page.locator("input").input_value() == "68"
            page.click("#toggle")
            page.wait_for_function("Number(document.querySelector('input').value)>68.2", timeout=4000)
            page.click("#toggle")
            assert not errors, errors
            page.close()
        browser.close()
    return result


if __name__ == "__main__":
    print(json.dumps(verify([Path(name) for name in sys.argv[1:]]), indent=2))
