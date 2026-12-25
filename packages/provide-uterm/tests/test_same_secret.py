#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Any text can be compared with a secret."""

from __future__ import annotations

import pytest
from provide.uterm.same_secret import same_secret


@pytest.mark.parametrize("text", ["", "secret", "r\u00e9sum\u00e9", "\udce9"])
def test_equal_is_the_same_and_nothing_else_is(text: str) -> None:
    assert same_secret(text, text)
    assert not same_secret(text, text + "x")
    assert not same_secret(text + "x", text)
