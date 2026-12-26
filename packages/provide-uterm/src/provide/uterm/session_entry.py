#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session's entry in the registry, as somebody may see it.

A tunnel's tokens and invitations are in the same document, as itself or as a
digest. They are for the session's object, and for nobody who reads the entry.
"""

from __future__ import annotations

import json
import re
from typing import Any

from provide.uterm.json_nesting import loads

TUNNEL_SECRETS = frozenset(
    {
        "worker_token",
        "worker_token_hash",
        "share_token",
        "share_token_hash",
        "share_invite_token",
        "share_invite_hash",
        "control_token",
        "control_token_hash",
        "control_invite_token",
        "control_invite_hash",
    }
)

_SURROGATE = re.compile("[\ud800-\udfff]")


def without_secrets(entry: dict[str, Any]) -> dict[str, Any]:
    """An entry without what its tunnel is opened with."""
    return {name: value for name, value in entry.items() if name not in TUNNEL_SECRETS}


def entry_as_shown(raw: str) -> str:
    """The same for an entry as it is stored. What is no entry has nothing of the kind, and stays as it is."""
    try:
        entry = loads(raw)
    except ValueError:
        return raw
    if not isinstance(entry, dict):
        return raw
    text = json.dumps(without_secrets(entry), ensure_ascii=False, separators=(",", ":"))
    return _SURROGATE.sub(lambda half: f"\\u{ord(half[0]):04x}", text)
