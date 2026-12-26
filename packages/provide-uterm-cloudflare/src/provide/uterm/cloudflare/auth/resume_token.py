#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a browser comes back with, and whom that is good for.

A token says itself whom it was given to, as a digest: so nothing more has to be
put away for it. It is looked up whole, so nobody can have it say another. Both
Workers write it the same way (corpus ``cfresumetoken``), for they share the table.
"""

from __future__ import annotations

import base64
import hashlib
import json
import secrets
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from provide.uterm.cloudflare.auth.visitor import Visitor

#: How many random bytes a resume token is made of.
_RESUME_TOKEN_BYTES = 32


def mark_of(random: str, visitor: Visitor) -> str:
    """Whom a token is for: a person, by issuer, tenant and name, or whoever has a link and did not sign in."""
    who, link = visitor.principal, visitor.link
    whom = [link and link.digest] if who is None else [who.claims.get("iss"), who.tenant_id, who.subject_id]
    # As JavaScript writes it, half a surrogate pair included.
    said = json.dumps([random, *whom], ensure_ascii=False, separators=(",", ":")).encode("utf-8", "backslashreplace")
    return base64.urlsafe_b64encode(hashlib.sha256(said).digest()).decode().rstrip("=")


def resume_token_for(visitor: Visitor) -> str:
    """A token for whoever opened a terminal."""
    random = secrets.token_urlsafe(_RESUME_TOKEN_BYTES)
    return f"{random}.{mark_of(random, visitor)}"


def is_resume_token_of(token: str, visitor: Visitor) -> bool:
    """Whether a token was given to whoever opened a terminal now."""
    random, _, mark = token.partition(".")
    return mark == mark_of(random, visitor)
