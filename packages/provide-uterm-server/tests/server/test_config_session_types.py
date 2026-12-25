#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A ``[[sessions]]`` field of the wrong type is a ``ValueError``, like any other bad config."""

from __future__ import annotations

import subprocess
import sys
from typing import Any

import pytest

from provide.uterm.server.config import config_from_mapping


@pytest.mark.parametrize(
    ("field", "value", "message"),
    [
        ("input_mode", ["open"], "invalid input_mode for s1"),
        ("input_mode", {"open": 1}, "invalid input_mode for s1"),
        ("visibility", ["public"], "invalid visibility for s1"),
        ("visibility", {"public": 1}, "invalid visibility for s1"),
        ("connector_config", 7, "invalid connector_config for s1: it must be a table"),
        ("connector_config", None, "invalid connector_config for s1: it must be a table"),
        ("connector_config", "ab", "invalid connector_config for s1: it must be a table"),
        # A list of pairs would otherwise be read as a table.
        ("connector_config", ["ab"], "invalid connector_config for s1: it must be a table"),
    ],
)
def test_a_session_field_of_the_wrong_type(field: str, value: Any, message: str) -> None:
    with pytest.raises(ValueError, match=message):
        config_from_mapping({"sessions": [{"session_id": "s1", field: value}]})


@pytest.mark.parametrize("module", ["config_schema_session", "config_schema", "bridge.fanout._routes"])
def test_a_module_can_be_the_first_one_to_be_imported(module: str) -> None:
    """The session schema and the schema that holds it once needed each other."""
    done = subprocess.run(
        [sys.executable, "-c", f"import provide.uterm.server.{module}"], capture_output=True, text=True, check=False
    )
    assert done.returncode == 0, done.stderr
