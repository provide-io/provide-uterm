#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What a newer sign-in and the end of a tunnel's tokens do, for ``gen_withdrawn_golden.py``."""

from __future__ import annotations

from typing import Any

from provide.uterm.server.app.factory_sweeps import sweep_tunnel_tokens
from provide.uterm.server.withdrawal import Visits
from provide.uterm.server.withdrawal_judge import AGENT
from provide.uterm.tunnel.token_hash import hash_token

NOW = 1_800_000_000.0
JWT_KEY = "not-a-secret-only-for-this-corpus-xx"  # pragma: allowlist secret


def forgotten() -> list[dict[str, Any]]:
    rows = []
    for ends_in_s in (None, 60, 0, -1, -86400):
        for agent in (None, "tunnel", "every worker"):
            tokens: dict[str, dict[str, object]] = {"s1": {"worker_token_hash": hash_token("run")}}
            if ends_in_s is not None:
                tokens["s1"]["expires_at"] = NOW + ends_in_s
            visits: Any = Visits(None)  # type: ignore[arg-type]
            visits.open("s1", "terminal", {})
            if agent == "tunnel":
                visits.open("s1", AGENT, {})
            sweep_tunnel_tokens(tokens, visits, now=NOW)
            rows.append({"expires_in_s": ends_in_s, "agent": agent, "forgotten": not tokens})
    return rows
