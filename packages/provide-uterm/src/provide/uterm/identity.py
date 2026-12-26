#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Who somebody is among the people of every tenant."""

from __future__ import annotations

from typing import Any


def identity_of(principal: Any) -> str | None:
    """Who *principal* is among the people of every tenant, or ``None`` when that is not known.

    A name means somebody within a tenant alone. No tenant has a slash in it,
    so the first one ends the tenant, which is empty for whoever has none.
    """
    subject = getattr(principal, "subject_id", None)
    return None if subject is None else identity_in(getattr(principal, "tenant_id", None), subject)


def identity_in(tenant_id: str | None, subject_id: str) -> str:
    """The person of that name in that tenant; see :func:`identity_of`."""
    return f"{tenant_id or ''}/{subject_id}"
