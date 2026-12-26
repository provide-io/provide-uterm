//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The one command that waits for an agent, and those there were before.
 *
 * Port of the command helpers of `provide.uterm.manager.routes.agent_ops`. A
 * worker is not called: it takes what waits for it with the answer to its next
 * report, and says with the one after that it has it.
 */

import type { AgentStatus } from "./agent.ts";

/** How many commands are remembered for each agent. */
export const MAX_COMMAND_HISTORY = 25;

/** A command that was queued. */
export interface QueuedCommand {
  seq: number;
  type: string;
  payload: Record<string, unknown>;
  /** The one before it that waits no longer. */
  replaces: number | null;
}

/** Change what is remembered of command `seq`. */
function remember(agent: AgentStatus, seq: number, updates: Record<string, unknown>): void {
  const row = agent.manager_command_history.findLast((one) => one.seq === seq);
  if (row !== undefined) {
    Object.assign(row, updates);
  }
}

/** Have nothing wait for the agent. */
export function dropCommand(agent: AgentStatus): void {
  agent.pending_command_seq = 0;
  agent.pending_command_type = null;
  agent.pending_command_payload = {};
}

/**
 * Have a command wait for the agent, in place of one it has not taken.
 *
 * Its number is one no command before it had. The reference begins again at one
 * when none waits, and a worker that still says it has command one, which it
 * took a while ago, is then never given the new one.
 */
export function queueCommand(
  agent: AgentStatus,
  type: string,
  payload: Record<string, unknown>,
  now: number,
): QueuedCommand {
  const before = agent.pending_command_seq;
  const seq = Math.max(before, ...agent.manager_command_history.map((row) => Number(row.seq) || 0)) + 1;
  if (agent.pending_command_type) {
    remember(agent, before, { status: "replaced", replaced_by: seq, updated_at: now });
  }
  agent.pending_command_seq = seq;
  agent.pending_command_type = type;
  agent.pending_command_payload = { ...payload };
  const queued = { seq, type, payload: { ...payload }, replaces: before > 0 ? before : null };
  agent.manager_command_history = [
    ...agent.manager_command_history,
    {
      seq,
      type,
      payload: { ...payload },
      status: "queued",
      queued_at: now,
      updated_at: now,
      replaces: queued.replaces,
      replaced_by: null,
      cancelled_reason: null,
    },
  ].slice(-MAX_COMMAND_HISTORY);
  return queued;
}

/** Take back the command that waits, and describe it. Nothing when none does. */
export function cancelCommand(agent: AgentStatus, now: number): Record<string, unknown> | undefined {
  const { pending_command_seq: seq, pending_command_type: type, pending_command_payload: payload } = agent;
  if (seq <= 0 || !type) {
    return undefined;
  }
  const reason = "operator_cancelled";
  remember(agent, seq, { status: "cancelled", cancelled_reason: reason, updated_at: now });
  dropCommand(agent);
  return { seq, type, payload, cancelled_reason: reason };
}

/** Note that the worker has command `seq`, which then waits no longer. */
export function acknowledgeCommand(agent: AgentStatus, seq: number, now: number): void {
  if (seq > 0 && seq === agent.pending_command_seq) {
    remember(agent, seq, { status: "acknowledged", updated_at: now });
    dropCommand(agent);
  }
}

/** What waits for a worker that has command `seq`, as it is told. */
export function waitingCommand(agent: AgentStatus, seq: number): Record<string, unknown> | undefined {
  const { pending_command_seq: waiting, pending_command_type: type, pending_command_payload: payload } = agent;
  return type && waiting > 0 && waiting !== seq ? { seq: waiting, type, payload } : undefined;
}
