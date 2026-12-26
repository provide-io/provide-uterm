//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { isRecord, newAgent, REGISTER_FIELDS, REPORT_FIELDS, readFields, SAVED_FIELDS } from "./agent.ts";

describe("newAgent", () => {
  it("knows nothing but what it is told", () => {
    expect(newAgent("a1", { state: "queued", level: 3 })).toMatchObject({
      agent_id: "a1",
      state: "queued",
      pid: null,
      recent_actions: [],
      pending_command_seq: 0,
      level: 3,
    });
    expect(newAgent("a1").state).toBe("unknown");
  });
});

describe("isRecord", () => {
  it.each([
    [{}, true],
    [[], false],
    [null, false],
    ["text", false],
  ])("%j: %s", (value, expected) => {
    expect(isRecord(value)).toBe(expected);
  });
});

describe("readFields", () => {
  it("reads numbers that are written as text, and keeps what it does not know", () => {
    const sent = { pid: "12", started_at: "1.5", state: "running", recent_actions: [{ action: "a" }], level: "3" };
    expect(readFields(sent, REGISTER_FIELDS)).toEqual({ data: { ...sent, pid: 12, started_at: 1.5 } });
  });

  it("takes nothing for what may be nothing", () => {
    const sent = { pid: null, state: null, recent_actions: null };
    expect(readFields(sent, REPORT_FIELDS)).toEqual({ data: sent });
  });

  it("names all that is wrong", () => {
    const sent = {
      session_id: 1,
      state: null,
      pid: 1.5,
      started_at: "soon",
      recent_actions: [{}, 2],
      paused: "yes",
      pending_command_payload: [],
      manager_command_history: "none",
    };
    expect(readFields(sent, SAVED_FIELDS)).toEqual({
      problems: [
        { type: "string_type", loc: ["session_id"], msg: "Input should be a valid string" },
        { type: "string_type", loc: ["state"], msg: "Input should be a valid string" },
        {
          type: "int_from_float",
          loc: ["pid"],
          msg: "Input should be a valid integer, got a number with a fractional part",
        },
        {
          type: "float_parsing",
          loc: ["started_at"],
          msg: "Input should be a valid number, unable to parse string as a number",
        },
        { type: "dict_type", loc: ["recent_actions", 1], msg: "Input should be a valid dictionary" },
        { type: "list_type", loc: ["manager_command_history"], msg: "Input should be a valid list" },
        { type: "bool_type", loc: ["paused"], msg: "Input should be a valid boolean" },
        { type: "dict_type", loc: ["pending_command_payload"], msg: "Input should be a valid dictionary" },
      ],
    });
  });

  it("takes a flag and an object for what they are", () => {
    const saved = { paused: true, pending_command_payload: { a: 1 }, pending_command_seq: 2 };
    expect(readFields(saved, SAVED_FIELDS)).toEqual({ data: saved });
  });
});
