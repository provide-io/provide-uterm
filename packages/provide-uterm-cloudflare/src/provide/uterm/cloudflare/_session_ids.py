#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a session may be called, and how it is found in a path."""

from __future__ import annotations

import re
from unicodedata import category
from urllib.parse import unquote, urlparse

#: A session's id in a path: letters, digits, ``_`` and ``-`` of any script.
SESSION_ID = r"[\w\-]{1,200}"

# In UTF-8, as on the hosted server. A key of the registry has room for 512.
_MAX_SESSION_ID_BYTES = 200


# The sessions that are a shell in the object itself, whatever else is known of them.
_SHELL_PREFIX = "ushell-"


def is_a_shell(session_id: str) -> bool:
    """Whether the object of this name runs commands, which only an admin may have it do.

    The commands reach every session and the registry, and ask nobody. So it
    does not matter whose the session is, who may see it, or who has a link.
    """
    return session_id.startswith(_SHELL_PREFIX)


def is_generated_shell(session_id: str) -> bool:
    """Whether a shell has the name format assigned by the connect route."""
    return re.fullmatch(r"ushell-[0-9a-f]{12}", session_id) is not None


def path_of(request: object) -> str:
    """The path that was asked for, as the caller wrote it before it was encoded.

    The Worker and the object behind it both read it here, so that the object
    never takes for one route what the Worker let through as another.
    """
    return unquote(urlparse(str(getattr(request, "url", ""))).path)


def names_a_session(session_id: str) -> bool:
    """Whether there can be a session of this name, which is one that a path can say.

    Python counts a number that is no digit (``²``, ``½``) among the characters of
    a word. The route matchers of the other languages do not.
    """
    return (
        re.fullmatch(SESSION_ID, session_id) is not None
        and len(session_id.encode()) <= _MAX_SESSION_ID_BYTES
        and all(category(char) != "No" for char in session_id)
    )
