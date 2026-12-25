#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# uv-package: provide-uterm-server
"""Generate the differential golden corpus for which recordings retention deletes.

`recording.retention_s` takes a file once that long has passed since it was last
written, and not before. **The recording of a session that is alive stays,
however long the session has been silent**: its recorder holds the file open and
would go on writing into one that nobody can open any more.

Alive is every state but `stopped`: a session in `error` is between two attempts
to connect. A file without a session belongs to one that was deleted.

Usage (from the repository root)::

    uv run --package provide-uterm-server python \\
        packages/provide-uterm-ts/testdata/gen_recordingsweep_golden.py
"""

from __future__ import annotations

import asyncio
import json
import os
import tempfile
from pathlib import Path
from typing import Any
from unittest.mock import patch

from provide.uterm.server.app.factory_sweeps import sweep_expired_recordings
from provide.uterm.server.bridge.hub import TermHub
from provide.uterm.server.config import config_from_mapping
from provide.uterm.server.registry import SessionRegistry

OUT = Path(__file__).with_name("recordingsweep_golden.json")

NOW = 1_700_000_000.0
RETENTION_S = 3600

# (name, the age of each file, the state of each session)
CASES: list[tuple[str, dict[str, int], dict[str, str]]] = [
    ("a file without a session", {"s1.jsonl": 3601}, {}),
    ("a file of just that age", {"s1.jsonl": 3600}, {}),
    ("a younger file", {"s1.jsonl": 3599}, {}),
    ("a session that ended", {"s1.jsonl": 7200}, {"s1": "stopped"}),
    ("a silent session", {"s1.jsonl": 7200}, {"s1": "running"}),
    ("a session that begins", {"s1.jsonl": 7200}, {"s1": "starting"}),
    ("a session between two attempts", {"s1.jsonl": 7200}, {"s1": "error"}),
    (
        "one of several",
        {"s1.jsonl": 7200, "s2.jsonl": 7200, "s10.jsonl": 7200},
        {"s1": "running", "s2": "stopped"},
    ),
    ("a file that is no recording", {"s1.txt": 7200, "s1.jsonl.old": 7200}, {}),
]


class _RoundEndError(Exception):
    """The sweep went round once."""


async def _row(name: str, ages: dict[str, int], states: dict[str, str]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        for file, age_s in ages.items():
            (directory / file).write_text("{}\n", encoding="utf-8")
            os.utime(directory / file, (NOW - age_s, NOW - age_s))
        config = config_from_mapping(
            {
                "sessions": [{"session_id": one, "connector_type": "shell", "auto_start": False} for one in states],
                "recording": {"directory": scratch, "retention_s": RETENTION_S},
            }
        )
        registry = SessionRegistry(
            config.sessions,
            hub=TermHub(),
            public_base_url="http://unused.example",
            recording=config.recording,
        )
        for status, definition in await registry.list_sessions_with_definitions():
            registry._runtime_for(definition)._state = states[status.session_id]  # type: ignore[assignment]
        with patch("asyncio.sleep", side_effect=[None, _RoundEndError]), patch("time.time", return_value=NOW):
            try:
                await sweep_expired_recordings(config=config, registry=registry)
            except _RoundEndError:
                pass
        left = {path.name for path in directory.iterdir()}
    return {"name": name, "ages_s": ages, "sessions": states, "deleted": sorted(set(ages) - left)}


async def _build() -> dict[str, Any]:
    return {"retention_s": RETENTION_S, "sweeps": [await _row(*case) for case in CASES]}


def main() -> int:
    """Write the golden corpus and report what it covers."""
    corpus = asyncio.run(_build())
    OUT.write_text(json.dumps(corpus, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT} ({len(CASES)} sweeps)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
