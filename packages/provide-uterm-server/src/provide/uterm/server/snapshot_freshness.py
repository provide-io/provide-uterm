#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How old a snapshot is that somebody is answered with."""

from __future__ import annotations

import time
from typing import Any


def stamp_freshness(snapshot: dict[str, Any], *, requested_fresh: bool, got_fresh: bool) -> dict[str, Any]:
    """Annotate a snapshot with how old it is and where it came from.

    Its ``ts`` alone does not tell an idle terminal from a worker that is gone:

    * ``snapshot_age_ms``   -- how stale, or ``None`` if the snapshot has no
      usable ``ts`` (an old worker, or a hand-built one in tests).
    * ``snapshot_source``   -- ``"fresh"`` only when a round trip to the
      worker was requested AND a newer snapshot came back. A request that
      timed out reports ``"cache"``, because that is what the caller is
      holding.
    * ``snapshot_requested`` -- whether a round trip was even attempted, so
      ``"cache"`` on a plain read is not misread as a worker that failed to
      answer.
    """
    ts = snapshot.get("ts")
    age_ms: int | None = None
    # ``bool`` is excluded explicitly because it is a subclass of ``int``:
    # a ``ts`` of ``True`` would otherwise date the snapshot to one second
    # after the epoch and report it as ~57 years stale. ``ts > 0`` rejects
    # the absent-timestamp default of 0 for the same reason.
    if isinstance(ts, int | float) and not isinstance(ts, bool) and ts > 0:
        # max(0, ...) clamps clock skew between the worker and this process.
        # A negative age says nothing, and a consumer comparing it against a
        # staleness threshold would sail straight past it.
        age_ms = max(0, int((time.time() - float(ts)) * 1000))
    snapshot["snapshot_age_ms"] = age_ms
    snapshot["snapshot_source"] = "fresh" if got_fresh else "cache"
    snapshot["snapshot_requested"] = requested_fresh
    return snapshot
