#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Fixtures of the shell's tests."""

from __future__ import annotations

from typing import TYPE_CHECKING

import pytest

from .web import Web, web_server

if TYPE_CHECKING:
    from collections.abc import Iterator


@pytest.fixture
def web() -> Iterator[Web]:
    """A web server of the test's own."""
    with web_server() as server:
        yield server
