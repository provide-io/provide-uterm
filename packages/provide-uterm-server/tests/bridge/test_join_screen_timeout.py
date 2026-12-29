#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Policy for a worker that never answers a new viewer."""

from __future__ import annotations

import pytest
from pydantic import ValidationError

from provide.uterm.server.config_schema import UtermServerConfig


def test_timeout_policy() -> None:
    assert UtermServerConfig().join_screen_timeout == "keep"
    for mode in ("keep", "retry", "warn"):
        assert UtermServerConfig.model_validate({"join_screen_timeout": mode}).join_screen_timeout == mode
    with pytest.raises(ValidationError):
        UtermServerConfig.model_validate({"join_screen_timeout": "other"})
