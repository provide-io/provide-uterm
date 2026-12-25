#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Nothing that ``pywrangler dev`` started outlives a test."""

from __future__ import annotations

import os
import subprocess

import dev_server
import pytest


# The first program passes no signal on, and the second may ignore it.
@pytest.mark.parametrize("second", ["sleep 60 & echo up; wait", "trap '' TERM; sleep 60 & echo up; wait"])
def test_the_whole_chain_is_stopped(second: str) -> None:
    process = dev_server.start(
        ["sh", "-c", 'sh -c "$SECOND" & exec sleep 60'],
        env={**os.environ, "SECOND": second},
        stdout=subprocess.PIPE,
        text=True,
    )
    assert process.stdout is not None
    with process.stdout:
        assert process.stdout.readline() == "up\n"
        dev_server.stop(process, timeout_s=0.5)
        assert process.returncode is not None
        # Everybody who held the pipe is gone, or this would wait for a minute.
        assert process.stdout.read() == ""
