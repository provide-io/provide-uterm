#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Keep third-party request URLs out of uTerm diagnostics."""

from __future__ import annotations

import logging
from contextlib import asynccontextmanager
from contextvars import ContextVar
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import AsyncGenerator

_uterm_request = ContextVar("uterm_request", default=False)


class _RequestFilter(logging.Filter):
    def filter(self, record: logging.LogRecord) -> bool:
        """Leave the embedding application's concurrent requests alone."""
        return not _uterm_request.get()


logging.getLogger("httpx2").addFilter(_RequestFilter())


@asynccontextmanager
async def private_http_request() -> AsyncGenerator[None]:
    """Suppress the library's URL-bearing request log, including on retries."""
    token = _uterm_request.set(True)
    try:
        yield
    finally:
        _uterm_request.reset(token)
