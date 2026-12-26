#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

from dataclasses import replace
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterable

    from provide.uterm.control.plane.memory.transaction import MemoryState, MemoryTransaction
    from provide.uterm.control.plane.ssh_key.types import SshKeyRecord


class MemorySshKeyStore:
    def __init__(self, state: MemoryState, tx: MemoryTransaction) -> None:
        self._state = state
        self._tx = tx

    async def add_ssh_key(self, record: SshKeyRecord) -> bool:
        if record.fingerprint in self._state.ssh_keys:
            return False
        self._state.ssh_keys[record.fingerprint] = record
        return True

    async def update_ssh_key(self, record: SshKeyRecord) -> bool:
        stored = self._state.ssh_keys.get(record.fingerprint)
        if stored is None:
            return False
        self._state.ssh_keys[record.fingerprint] = replace(
            stored, role=record.role, last_seen_at=record.last_seen_at, last_used_at=record.last_used_at
        )
        return True

    async def get_ssh_key(self, fingerprint: str) -> SshKeyRecord | None:
        return self._state.ssh_keys.get(fingerprint)

    async def list_ssh_keys(self, tenant_id: str | None, subject_id: str | None = None) -> list[SshKeyRecord]:
        found = [
            record
            for record in self._state.ssh_keys.values()
            if record.tenant_id == tenant_id and subject_id in (None, record.subject_id)
        ]
        return _oldest_first(found)

    async def list_every_ssh_key(self) -> list[SshKeyRecord]:
        return _oldest_first(self._state.ssh_keys.values())

    async def count_ssh_keys(self) -> int:
        return len(self._state.ssh_keys)

    async def delete_ssh_key(self, fingerprint: str) -> bool:
        return self._state.ssh_keys.pop(fingerprint, None) is not None


def _oldest_first(records: Iterable[SshKeyRecord]) -> list[SshKeyRecord]:
    return sorted(records, key=lambda record: (record.created_at, record.fingerprint))
