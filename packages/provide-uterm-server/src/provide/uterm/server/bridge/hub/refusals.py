#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Why a read of a session is refused though the request is in order, and what its caller is told."""

from __future__ import annotations

from contextlib import contextmanager
from typing import TYPE_CHECKING

from fastapi import HTTPException

if TYPE_CHECKING:
    from collections.abc import Generator


class OutputPolicyUnavailableError(Exception):
    """What must be hidden from the reader is not known, so nothing can be shown."""


class TooManyWatchersError(RuntimeError):
    """The session is watched by as many as may."""


@contextmanager
def refusals_answered() -> Generator[None]:
    """Answer a caller over HTTP with the status that fits, for neither is a fault of the server's code."""
    try:
        yield
    except OutputPolicyUnavailableError:
        raise HTTPException(status_code=503, detail="output policy unavailable") from None
    except TooManyWatchersError:
        raise HTTPException(status_code=429, detail="too many watchers of this session") from None
