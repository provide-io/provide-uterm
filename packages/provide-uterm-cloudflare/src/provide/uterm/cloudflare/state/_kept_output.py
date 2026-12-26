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


def kept_of(kind: str, frame: dict[str, Any]) -> dict[str, Any]:
    """A copy of *frame* as the session's events have it."""
    without_secrets = _printed if kind == "term" else redact
    content = _CONTENT.get(kind, ())
    return {
        name: redact_structure(value, without_secrets) if name in content else value for name, value in frame.items()
    }


def _printed(text: str) -> str:
    longest = TerminalDefaults.MAX_EVENT_DATA_CHARS
    seen = text[:_LOOKED_THROUGH]
    if len(seen) < len(text):
        # It may end within a secret, which goes on to the end of its word, or
        # within a key, which goes on for many lines.
        word = max(seen.rfind(" "), seen.rfind("\n")) + 1
        seen = seen[:word] if word > longest else seen
        key = seen.rfind("-----BEGIN ")
        if seen[key:].count("PRIVATE KEY-----") == 1:
            # Its first line is there, and its last is not.
            seen = seen[:key]
    return redact(seen)[:longest]
