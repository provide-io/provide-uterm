#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The part of a runtime's double that decides who may watch, which is the real one."""

from __future__ import annotations

from provide.uterm.cloudflare.do.session_runtime.auth import _AuthMixin


class Reader:
    """Somebody without a name and without a link, unless the double says otherwise."""

    may_read_session = _AuthMixin.may_read_session

    async def browser_role_for_request(self, _request: object) -> str:
        return "viewer"

    def _share_role_for_request(self, _request: object) -> str | None:
        return None

    async def browser_subject_for_request(self, _request: object) -> str | None:
        return None
