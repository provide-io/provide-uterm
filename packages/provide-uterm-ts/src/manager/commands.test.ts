//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { newAgent } from "./agent.ts";
import {
  acknowledgeCommand,
  cancelCommand,
  dropCommand,
  MAX_COMMAND_HISTORY,
  queueCommand,
  waitingCommand,
} from "./commands.ts";

describe("the command that waits for an agent", () => {
  it("waits until the worker has it", () => {
    const agent = newAgent("a1");
    const payload = { goal: "win" };
    expect(waitingCommand(agent, 0)).toBeUndefined();
    expect(queueCommand(agent, "set_goal", payload, 10)).toEqual({ seq: 1, type: "set_goal", payload, replaces: null });
    expect(waitingCommand(agent, 0)).toEqual({ seq: 1, type: "set_goal", payload });
    // It has it already, and has not said so to somebody who noted it.
    expect(waitingCommand(agent, 1)).toBeUndefined();
    acknowledgeCommand(agent, 0, 11);
    acknowledgeCommand(agent, 5, 11);
    expect(waitingCommand(agent, 0)).toBeDefined();
    acknowledgeCommand(agent, 1, 12);
    expect(waitingCommand(agent, 0)).toBeUndefined();
    expect(agent.manager_command_history).toEqual([
      {
        seq: 1,
        type: "set_goal",
        payload,
        status: "acknowledged",
        queued_at: 10,
        updated_at: 12,
        replaces: null,
        replaced_by: null,
        cancelled_reason: null,
      },
    ]);
  });

  it("gives way to the next", () => {
    const agent = newAgent("a1");
    queueCommand(agent, "pause", {}, 1);
    expect(queueCommand(agent, "resume", {}, 2)).toMatchObject({ seq: 2, replaces: 1 });
    expect(agent.manager_command_history).toMatchObject([
      { seq: 1, status: "replaced", replaced_by: 2, updated_at: 2 },
      { seq: 2, status: "queued", replaces: 1 },
    ]);
  });

  it("has a number that none before it had, so that a worker that has the last one is given it", () => {
    const agent = newAgent("a1");
    queueCommand(agent, "pause", {}, 1);
    acknowledgeCommand(agent, 1, 2);
    expect(queueCommand(agent, "resume", {}, 3)).toMatchObject({ seq: 2, replaces: null });
    expect(waitingCommand(agent, 1)).toMatchObject({ seq: 2, type: "resume" });
  });

  it("can be taken back", () => {
    const agent = newAgent("a1");
    expect(cancelCommand(agent, 1)).toBeUndefined();
    queueCommand(agent, "restart", {}, 1);
    const cancelled_reason = "operator_cancelled";
    expect(cancelCommand(agent, 2)).toEqual({ seq: 1, type: "restart", payload: {}, cancelled_reason });
    expect(agent.manager_command_history).toMatchObject([{ status: "cancelled", cancelled_reason, updated_at: 2 }]);
    expect(waitingCommand(agent, 0)).toBeUndefined();
    agent.pending_command_seq = 4;
    expect(cancelCommand(agent, 3)).toBeUndefined();
  });

  it("is forgotten without a word", () => {
    const agent = newAgent("a1", { manager_command_history: [{ seq: "x" }] });
    queueCommand(agent, "restart", {}, 1);
    agent.manager_command_history = [];
    acknowledgeCommand(agent, 1, 2);
    dropCommand(agent);
    expect(agent).toMatchObject({
      pending_command_seq: 0,
      pending_command_type: null,
      pending_command_payload: {},
      manager_command_history: [],
    });
  });

  it("is the one with its number, not the last there was", () => {
    const agent = newAgent("a1", {
      pending_command_seq: 1,
      pending_command_type: "pause",
      manager_command_history: [
        { seq: 1, status: "queued" },
        { seq: 2, status: "queued" },
      ],
    });
    cancelCommand(agent, 5);
    expect(agent.manager_command_history).toMatchObject([{ status: "cancelled" }, { status: "queued" }]);
  });

  it("is none that lacks its number or its type", () => {
    const kept = [{ seq: 3, status: "acknowledged" }];
    const unnamed = newAgent("a1", { pending_command_seq: 3, manager_command_history: kept });
    expect(waitingCommand(unnamed, 0)).toBeUndefined();
    queueCommand(unnamed, "pause", {}, 1);
    expect(unnamed.manager_command_history[0]).toEqual(kept[0]);

    const unnumbered = newAgent("a1", { pending_command_type: "pause" });
    expect(waitingCommand(unnumbered, 5)).toBeUndefined();
    expect(cancelCommand(unnumbered, 1)).toBeUndefined();
    acknowledgeCommand(unnumbered, 0, 1);
    expect(unnumbered.pending_command_type).toBe("pause");
  });

  it("is one of the last that are remembered", () => {
    const agent = newAgent("a1");
    for (let count = 0; count < MAX_COMMAND_HISTORY + 3; count += 1) {
      queueCommand(agent, "pause", {}, count);
    }
    expect(agent.manager_command_history).toHaveLength(MAX_COMMAND_HISTORY);
    expect(agent.manager_command_history[0]).toMatchObject({ seq: 4 });
  });
});
