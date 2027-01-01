#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The base every section of the server configuration is built on."""

from __future__ import annotations

from pydantic import BaseModel, ConfigDict

SERVER_BUILTIN_CONNECTOR_TYPES = frozenset({"external", "shell", "ssh", "telnet", "websocket", "ushell"})
# Its commands work with the server's own rights: it fetches whatever address it is told.
ADMIN_ONLY_CONNECTOR_TYPES = frozenset({"ushell"})
# They reach the server's own machine: whoever says what such a session runs, or which
# socket it reads, does that with the server's own account.
HOST_CONNECTOR_TYPES = frozenset({"pty", "pty_capture"})


class ServerBaseModel(BaseModel):
    """Base class for mutable server models with strict validation."""

    # A refused value is not quoted back: several fields hold credentials, and
    # a startup error ends up in the service's log.
    model_config = ConfigDict(extra="forbid", hide_input_in_errors=True)
