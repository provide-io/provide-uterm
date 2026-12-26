#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

from typing import TYPE_CHECKING, Protocol

if TYPE_CHECKING:
    from provide.uterm.control.plane.ssh_key.types import SshKeyRecord


class SshKeyStore(Protocol):
    """Transaction-bound persistence for registered SSH keys.

    A dumb row layer: tenants, limits and roles are the caller's to enforce.
    """

    async def add_ssh_key(self, record: SshKeyRecord) -> bool:
        """Store a new key; False, and nothing is changed, if its fingerprint is taken."""
        ...

    async def update_ssh_key(self, record: SshKeyRecord) -> bool:
        """Store the role and the times of a key that exists; False if it does not.

        What a key is and whom it stands for never changes.
        """
        ...

    async def get_ssh_key(self, fingerprint: str) -> SshKeyRecord | None: ...

    async def list_ssh_keys(self, tenant_id: str | None, subject_id: str | None = None) -> list[SshKeyRecord]:
        """The keys of a tenant, or of one subject in it, the oldest first.

        No tenant is a tenant of its own here, never a wildcard.
        """
        ...

    async def list_every_ssh_key(self) -> list[SshKeyRecord]:
        """The keys of all tenants and of none, the oldest first."""
        ...

    async def count_ssh_keys(self) -> int: ...

    async def delete_ssh_key(self, fingerprint: str) -> bool: ...
