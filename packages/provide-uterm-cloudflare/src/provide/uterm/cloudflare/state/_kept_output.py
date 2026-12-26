#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What is kept of a frame that a worker sent.

As at the hosted server (``MessageRouter.append_event``): without the secrets
that can be told by their looks, and of what a terminal printed no more than one
event holds. Whoever reads the events later, and every webhook, gets that.
Whoever watches gets the frame itself.
"""

from __future__ import annotations

import re
from typing import Any

from provide.uterm.cloudflare.api._redaction_rules import redact

from provide.uterm.defaults import TerminalDefaults
from provide.uterm.redaction import redact_structure

# Where a frame of a kind has what the terminal showed. The route that makes an
# annotation redacts all of it.
_CONTENT = {
    "term": ("data",),
    "snapshot": ("screen", "raw_tail", "prompt_detected"),
    "analysis": ("formatted", "raw"),
}
# The rest is for a secret that begins in what is kept and ends after it.
_LOOKED_THROUGH = 2 * TerminalDefaults.MAX_EVENT_DATA_CHARS
# Up to where a secret can have ended in what is redacted already.
_UP_TO_AN_END = re.compile(r".*(?:[ \n,;&]|REDACTED\])", re.DOTALL)


def kept_of(kind: str, frame: dict[str, Any]) -> dict[str, Any]:
    """A copy of *frame* as the session's events have it."""
    without_secrets = _printed if kind == "term" else redact
    content = _CONTENT.get(kind, ())
    return {
        name: redact_structure(value, without_secrets) if name in content else value for name, value in frame.items()
    }


def _printed(text: str) -> str:
    seen = text[:_LOOKED_THROUGH]
    kept = redact(seen)
    if len(seen) < len(text) and len(kept) < len(seen):
        # It may end within a secret, of which no rule knows the piece. That has
        # moved forward with what became shorter before it.
        ended = _UP_TO_AN_END.match(kept)
        kept = ended[0] if ended else ""
    return kept[: TerminalDefaults.MAX_EVENT_DATA_CHARS]
