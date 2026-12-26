#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

from typing import TYPE_CHECKING, Any

from provide.uterm.control.plane.ssh_key.types import SshKeyRecord

if TYPE_CHECKING:
    from provide.uterm.control.plane.sqlite.transaction import SqliteTransaction

# Spelled out in each statement, as in the other stores: put together from
# parts, a statement reads as an injection to ruff and to bandit.
_SELECT_BY_FINGERPRINT = (
    "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role, "
    "created_at, created_by, last_seen_at, last_used_at, expires_at "
    "FROM cp_ssh_keys WHERE fingerprint = ?"
)

# ``IS`` and not ``=``: no tenant equals no tenant.
_SELECT_BY_TENANT = (
    "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role, "
    "created_at, created_by, last_seen_at, last_used_at, expires_at "
    "FROM cp_ssh_keys WHERE tenant_id IS ? AND (? IS NULL OR subject_id = ?) "
    "ORDER BY created_at, fingerprint"
)

_SELECT_EVERY = (
    "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role, "
    "created_at, created_by, last_seen_at, last_used_at, expires_at "
    "FROM cp_ssh_keys ORDER BY created_at, fingerprint"
)


class SqliteSshKeyStore:
    def __init__(self, tx: SqliteTransaction) -> None:
        self._tx = tx

    async def _changed(self, sql: str, parameters: tuple[Any, ...]) -> bool:
        cursor = await self._tx.conn.execute(sql, parameters)
        changed = cursor.rowcount
        await cursor.close()
        return bool(changed)

    async def add_ssh_key(self, record: SshKeyRecord) -> bool:
        return await self._changed(
            "INSERT INTO cp_ssh_keys("
            "fingerprint, public_key, key_type, name, subject_id, tenant_id, role, "
            "created_at, created_by, last_seen_at, last_used_at, expires_at) "
            "VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(fingerprint) DO NOTHING",
            (
                record.fingerprint,
                record.public_key,
                record.key_type,
                record.name,
                record.subject_id,
                record.tenant_id,
                record.role,
                record.created_at,
                record.created_by,
                record.last_seen_at,
                record.last_used_at,
                record.expires_at,
            ),
        )

    async def update_ssh_key(self, record: SshKeyRecord) -> bool:
        return await self._changed(
            "UPDATE cp_ssh_keys SET role = ?, last_seen_at = ?, last_used_at = ? WHERE fingerprint = ?",
            (record.role, record.last_seen_at, record.last_used_at, record.fingerprint),
        )

    async def get_ssh_key(self, fingerprint: str) -> SshKeyRecord | None:
        cursor = await self._tx.conn.execute(_SELECT_BY_FINGERPRINT, (fingerprint,))
        row = await cursor.fetchone()
        await cursor.close()
        return None if row is None else SshKeyRecord(**dict(row))

    async def list_ssh_keys(self, tenant_id: str | None, subject_id: str | None = None) -> list[SshKeyRecord]:
        return await self._listed(_SELECT_BY_TENANT, (tenant_id, subject_id, subject_id))

    async def list_every_ssh_key(self) -> list[SshKeyRecord]:
        return await self._listed(_SELECT_EVERY, ())

    async def _listed(self, sql: str, parameters: tuple[Any, ...]) -> list[SshKeyRecord]:
        cursor = await self._tx.conn.execute(sql, parameters)
        rows = await cursor.fetchall()
        await cursor.close()
        return [SshKeyRecord(**dict(row)) for row in rows]

    async def count_ssh_keys(self) -> int:
        cursor = await self._tx.conn.execute("SELECT COUNT(*) FROM cp_ssh_keys")
        row = await cursor.fetchone()
        await cursor.close()
        assert row is not None
        return int(row[0])

    async def delete_ssh_key(self, fingerprint: str) -> bool:
        return await self._changed("DELETE FROM cp_ssh_keys WHERE fingerprint = ?", (fingerprint,))
