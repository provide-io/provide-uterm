#!/usr/bin/env python3
#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Write golden_py.sqlite, as the Python engine makes it, from golden_py.json.

Usage (from the repo root), after a change of the schema or of the JSON:
    uv run python packages/provide-uterm-go/controlplane/sqlite/testdata/make_golden.py
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path

from provide.uterm.control.plane import ControlPlaneConfig
from provide.uterm.control.plane.approval.types import ApprovalRecord
from provide.uterm.control.plane.lease.types import LeaseRecord
from provide.uterm.control.plane.session.types import SessionRecord
from provide.uterm.control.plane.sqlite import SqliteControlPlane
from provide.uterm.control.plane.ssh_key.types import SshKeyRecord
from provide.uterm.control.plane.token.types import ResumeTokenRecord, SessionTokenRecord

HERE = Path(__file__).parent


async def write(database: Path, golden: dict) -> None:
    plane = SqliteControlPlane(ControlPlaneConfig(database_url=str(database)))
    try:
        await plane.migrate()
        tx = await plane.begin()
        for row in golden["sessions"]:
            await plane.session_store(tx).upsert_session(SessionRecord(**row))
        for row in golden["session_tokens"]:
            await plane.token_store(tx).put_session_token(SessionTokenRecord(**row))
        for row in golden["resume_tokens"]:
            await plane.token_store(tx).create_resume_token(ResumeTokenRecord(**row))
        for row in golden["approvals"]:
            await plane.approval_store(tx).put_approval(ApprovalRecord(**row))
        for row in golden["leases"]:
            await plane.lease_store(tx).put_lease(LeaseRecord(**row))
        for row in golden["ssh_keys"]:
            await plane.ssh_key_store(tx).add_ssh_key(SshKeyRecord(**row))
        await tx.commit()
        await plane.set_audit_head(golden["audit_head"]["seq"], golden["audit_head"]["record_hash"])
    finally:
        await plane.close()


if __name__ == "__main__":
    target = HERE / "golden_py.sqlite"
    target.unlink(missing_ok=True)
    asyncio.run(write(target, json.loads((HERE / "golden_py.json").read_text())))
