#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Registration replies have the same limits in each command and port."""

from __future__ import annotations

import io
import json
import urllib.error
from pathlib import Path
from unittest.mock import patch

import pytest

from provide.uterm.cli import inspect, share, tunnel

_CASES = json.loads((Path(__file__).resolve().parents[4] / "spec/tunnel_registration.json").read_text())
_COMMANDS = (share, tunnel, inspect)


@pytest.mark.parametrize("command", _COMMANDS)
@pytest.mark.parametrize("case", _CASES)
def test_registration_limits(command, case, unused_tcp_port):
    assert len(_CASES) == 9
    body = case["body"].encode() + b" " * case["padding"]
    args = () if command is share else (1,)
    with patch("provide.uterm.cli._opener.open_named", return_value=io.BytesIO(body)):
        if case["accept"]:
            assert (
                command._create_tunnel(f"http://127.0.0.1:{unused_tcp_port}", "name", None, *args)["ws_endpoint"]
                == "/ws"
            )
        else:
            with pytest.raises(SystemExit, match="1"):
                command._create_tunnel(f"http://127.0.0.1:{unused_tcp_port}", "name", None, *args)


@pytest.mark.parametrize(
    "body,detail",
    [(b"no\x1b[2J\nthanks", "no[2Jthanks"), (b"x" * 2049, "x" * 2048), (b"x" * 65537, "")],
    ids=["controls", "detail", "body"],
)
def test_bounded_error(body, detail, capsys, unused_tcp_port):
    error = urllib.error.HTTPError(f"http://127.0.0.1:{unused_tcp_port}", 403, "refused", {}, io.BytesIO(body))
    with patch("provide.uterm.cli._opener.open_named", side_effect=error), pytest.raises(SystemExit):
        share._create_tunnel(f"http://127.0.0.1:{unused_tcp_port}", "name", None)
    assert capsys.readouterr().err == f"error: tunnel creation failed (HTTP 403): {detail}\n"
