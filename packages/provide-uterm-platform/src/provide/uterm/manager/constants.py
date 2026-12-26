#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Timing constants for the swarm manager."""

from __future__ import annotations

# How long to wait after an agent's last heartbeat before declaring it dead.
HEARTBEAT_TIMEOUT_S: float = 60.0

# How often the manager persists swarm state to disk.
SAVE_INTERVAL_S: float = 60.0

# How long a manager that stops waits for open connections before it ends them.
SHUTDOWN_GRACE_S: int = 10

# Default timeseries sample interval.
TIMESERIES_INTERVAL_S: int = 20

# Epoch detection: a turn-count drop exceeding this ratio of the previous
# total signals a swarm restart (new epoch).
EPOCH_TURN_DROP_RATIO: float = 0.20

# Minimum absolute turn drop to trigger an epoch boundary.
EPOCH_TURN_DROP_MIN: int = 50

# Default health-check polling interval (seconds).
HEALTH_CHECK_INTERVAL_S: int = 10

# Worker log rotation: rotate on spawn when file exceeds this size.
WORKER_LOG_MAX_BYTES: int = 50 * 1024 * 1024  # 50 MB

# Worker log retention: delete stale .prev files after this age.
WORKER_LOG_RETENTION_S: float = 3.0 * 86400  # 3 days

# Timeseries rotation: rotate when file exceeds this size.
TIMESERIES_MAX_BYTES: int = 50 * 1024 * 1024  # 50 MB

# Timeseries retention: delete old timeseries files after this age.
TIMESERIES_RETENTION_S: float = 7.0 * 86400  # 7 days

# Environment variable naming the directory that swarm config files must live
# under. Spawn requests are refused unless a config dir is configured (here or
# via ManagerConfig.spawn_config_dir) and the resolved config path is contained
# within it — this is the spawn sandbox.
CONFIG_DIR_ENV_VAR: str = "UTERM_CONFIG_DIR"

# Agent life-cycle state sets. The ``state`` field on an agent status is a bare
# string (see manager/models.py AgentStatusBase); these frozensets are the
# canonical membership tests used across the monitor, core manager, and routes.

# Terminal states: the agent has finished and can be pruned/removed.
TERMINAL_STATES: frozenset[str] = frozenset({"stopped", "error", "completed"})

# Active states: the agent counts toward the desired-count / keep-alive tally.
ACTIVE_STATES: frozenset[str] = frozenset({"running", "queued", "recovering", "blocked"})

# Running states: the agent is live (not merely queued) — heartbeat-tracked.
RUNNING_STATES: frozenset[str] = frozenset({"running", "recovering", "blocked"})
