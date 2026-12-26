#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A character whose bytes come in two frames of a tunnel is shown as that character."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
from types import ModuleType

import pytest

pytestmark = pytest.mark.timeout(60)

_GENERATOR = Path(__file__).parents[3] / "provide-uterm-ts/testdata/gen_workerframes_golden.py"


@pytest.fixture(scope="module")
def generator() -> ModuleType:
    spec = importlib.util.spec_from_file_location("gen_workerframes_golden", _GENERATOR)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_a_character_split_over_two_frames(generator: ModuleType) -> None:
    raw = "\U0001f600".encode()
    row = generator._data_row("split", False, generator._frames(b"a" + raw[:2], raw[2:] + b"b"))
    assert row["shown"] == "a\U0001f600b"


def test_the_rows_of_the_corpus(generator: ModuleType) -> None:
    corpus = json.loads(generator.OUT.read_text(encoding="utf-8"))
    assert [generator._data_row(*case) for case in generator.TUNNEL_DATA] == corpus["tunnel_data"]
    assert [generator._activity_row(*case) for case in generator.ACTIVITY] == corpus["activity"]
