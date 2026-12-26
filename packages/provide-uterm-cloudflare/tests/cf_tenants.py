#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The people and the sessions of ``tenantaccess_golden.json``, which the hosted server writes, at the edge."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from cf_session_doubles import Fleet, signed_in

CORPUS: dict[str, Any] = json.loads(
    (Path(__file__).parents[2] / "provide-uterm-ts" / "testdata" / "tenantaccess_golden.json").read_text("utf-8")
)
WHO = {
    name: signed_in(person["role"], person["subject"], person["tenant"]) for name, person in CORPUS["people"].items()
}
SESSIONS = {session["session_id"]: session for session in CORPUS["sessions"]}
UNUSED = "nowhere"


def fleet_of_all() -> Fleet:
    fleet = Fleet()
    for session_id, session in SESSIONS.items():
        fleet.registry.say(session_id, connector_type="shell", created_at=1.0, **session)
    return fleet
