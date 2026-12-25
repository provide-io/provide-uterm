#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a note among the events may say."""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, signed_in


async def _annotate(edge: Edge, **note: Any) -> tuple[int, Any]:
    return await edge.ask("/api/sessions/s1/annotate", method="POST", body=note, headers=signed_in())


@pytest.mark.parametrize("note", [{}, {"label": None}, {"label": "  "}])
async def test_a_note_needs_a_label(note: dict[str, Any]) -> None:
    edge = Edge()
    assert await _annotate(edge, **note) == (400, {"error": "label is required"})
    assert edge.runtime.store.list_events_since("s1", 0) == []


async def test_what_is_null_is_left_out() -> None:
    edge = Edge()
    assert (await _annotate(edge, label="deployed", description=None, severity=None))[0] == 200
    (event,) = edge.runtime.store.list_events_since("s1", 0)
    assert {key: event["data"][key] for key in ("label", "description", "severity")} == {
        "label": "deployed",
        "description": "",
        "severity": "info",
    }
