#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True, slots=True)
class SshKeyRecord:
    """A public key and the person or program it stands for.

    Times are epoch seconds, as in every other ``cp_*`` table.
    """

    fingerprint: str
    public_key: str
    key_type: str
    name: str
    subject_id: str
    tenant_id: str | None
    role: str
    created_at: float
    created_by: str
    # When the subject last signed in in the ordinary way.
    last_seen_at: float
    last_used_at: float | None = None
    # Only a key that an admin added for somebody has one, and only such a key
    # goes without the idle limit.
    expires_at: float | None = None
