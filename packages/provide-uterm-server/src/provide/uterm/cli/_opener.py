#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""How the commands ask a server that was named: that one, with its token, and no other."""

from __future__ import annotations

import urllib.request
from typing import Any


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """Leave a redirect an answer, which is an error: urllib would take the token along to another host."""

    def redirect_request(self, *_args: Any, **_kwargs: Any) -> None:
        return None


def open_named(request: urllib.request.Request) -> Any:
    """Open *request* where it leads, and nowhere else.

    Raises ``urllib.error.HTTPError`` for a redirect, as for every answer that is no success.
    """
    return urllib.request.build_opener(_NoRedirect).open(request)
