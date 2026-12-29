# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Check generated loops against the uTerm renderer."""

import sys
from pathlib import Path

from PIL import Image

from provide.uterm.render.image import image_to_ansi_frames

paths = sorted((Path(sys.argv[1]) / "gifs").glob("*.gif"))
assert len(paths) == 27
for path in paths:
    frames, fps = image_to_ansi_frames(path.read_bytes(), cols=96, rows=30)
    src = Image.open(path)
    assert src.info["loop"] == 0 and len(set(frames)) >= 25 and len(frames) in [32, 256] and fps == 10
    assert all(len(f.splitlines()) == 30 for f in frames)
    print(path.name, src.size, len(frames), len(set(frames)), fps, flush=True)
