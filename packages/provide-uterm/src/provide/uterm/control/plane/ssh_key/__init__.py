#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Persistence for the SSH keys that people log in with through a gateway.

The design is ``docs/decisions/ard-ssh-gateway-login.md``. Who may add or use a key is
decided by the server; this package only keeps the rows.
"""

from __future__ import annotations

from provide.uterm.control.plane.ssh_key.store import SshKeyStore
from provide.uterm.control.plane.ssh_key.types import SshKeyRecord

__all__ = ["SshKeyRecord", "SshKeyStore"]
