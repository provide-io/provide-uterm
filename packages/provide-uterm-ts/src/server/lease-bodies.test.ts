//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a request about a lease may ask for: as the models of the reference take it. */

import { describe, expect, it } from "vitest";
import { acquireOf, heartbeatOf, inputModeOf, sendOf } from "./lease-bodies.ts";

const asked = (body?: string) =>
  new Request("http://127.0.0.1/", {
    method: "POST",
    headers: { "content-type": "application/json" },
    ...(body !== undefined && { body }),
  });

/** What is read of `body`, or how it is refused. */
async function read(what: (request: Request) => Promise<unknown>, body: unknown): Promise<unknown> {
  const answer = await what(asked(typeof body === "string" ? body : JSON.stringify(body)));
  return answer instanceof Response ? [answer.status, (await answer.json()).detail] : answer;
}

describe("how long a lease is to last", () => {
  const WRONG = [422, "lease_s must be a whole number from 1 to 14400"];

  it.each<[string, number]>([
    ["60", 60],
    ["60.0", 60],
    ['"60"', 60],
    ['" +60 "', 60],
    ['"60.00"', 60],
    ['"6_0"', 60],
    ["true", 1],
    ["1", 1],
    ["14400", 14_400],
  ])("may be %s", async (text, leaseS) => {
    expect(await read(heartbeatOf, `{"lease_s": ${text}}`)).toEqual({ leaseS });
  });

  it.each([
    "0",
    "14401",
    "60.5",
    "-1",
    "false",
    "null",
    "[1]",
    "{}",
    "1e999",
    "NaN",
    '""',
    '"0x3c"',
    '"1e2"',
    '"60.5"',
    '"6__0"',
    '"a 60"',
    '"60 a"',
    '"٦٠"',
  ])("is not %s", async (text) => {
    expect(await read(heartbeatOf, `{"lease_s": ${text}}`)).toEqual(WRONG);
    expect(await read(acquireOf, `{"lease_s": ${text}}`)).toEqual(WRONG);
  });

  it("is a minute and a half unless it is said", async () => {
    expect(await heartbeatOf(asked())).toEqual({ leaseS: 90 });
    expect(await read(heartbeatOf, "null")).toEqual({ leaseS: 90 });
    expect(await acquireOf(asked())).toEqual({ owner: "operator", leaseS: 90 });
  });
});

describe("who a lease is for", () => {
  it.each(["a", "a".repeat(200), "😀".repeat(200)])("has a name: %s", async (owner) => {
    expect(await read(acquireOf, { owner })).toEqual({ owner, leaseS: 90 });
  });

  it.each(["", "a".repeat(201), 7, null, ["a"]])("has no other name: %j", async (owner) => {
    expect(await read(acquireOf, { owner })).toEqual([422, "owner must be a string of 1 to 200 characters"]);
  });
});

describe("what is typed", () => {
  const PLAIN = { keys: "x", expectPromptId: undefined, expectRegex: undefined, timeoutMs: 2000, pollIntervalMs: 120 };

  it.each<[object, object]>([
    [{}, {}],
    [{ keys: "" }, { keys: "" }],
    [{ keys: "x".repeat(10_000) }, { keys: "x".repeat(10_000) }],
    [{ expect_prompt_id: null, expect_regex: null }, {}],
    [
      { expect_prompt_id: "p".repeat(200), expect_regex: "r".repeat(200) },
      { expectPromptId: "p".repeat(200), expectRegex: "r".repeat(200) },
    ],
    [{ expect_regex: "" }, { expectRegex: "" }],
    [
      { timeout_ms: 100, poll_interval_ms: 50 },
      { timeoutMs: 100, pollIntervalMs: 50 },
    ],
    [
      { timeout_ms: 30_000, poll_interval_ms: 5000 },
      { timeoutMs: 30_000, pollIntervalMs: 5000 },
    ],
  ])("may be %j", async (given, wanted) => {
    expect(await read(sendOf, { keys: "x", ...given })).toEqual({ ...PLAIN, ...wanted });
  });

  it.each<[object, string]>([
    [{ keys: undefined }, "keys must be a string of 0 to 10000 characters"],
    [{ keys: "x".repeat(10_001) }, "keys must be a string of 0 to 10000 characters"],
    [{ keys: 7 }, "keys must be a string of 0 to 10000 characters"],
    [{ expect_prompt_id: "p".repeat(201) }, "expect_prompt_id must be a string of 0 to 200 characters"],
    [{ expect_regex: 3 }, "expect_regex must be a string of 0 to 200 characters"],
    [{ timeout_ms: 99 }, "timeout_ms must be a whole number from 100 to 30000"],
    [{ timeout_ms: 30_001 }, "timeout_ms must be a whole number from 100 to 30000"],
    [{ timeout_ms: null }, "timeout_ms must be a whole number from 100 to 30000"],
    [{ poll_interval_ms: 49 }, "poll_interval_ms must be a whole number from 50 to 5000"],
    [{ poll_interval_ms: 5001 }, "poll_interval_ms must be a whole number from 50 to 5000"],
  ])("is not %j", async (given, detail) => {
    expect(await read(sendOf, { keys: "x", ...given })).toEqual([422, detail]);
  });
});

describe("the mode a worker names", () => {
  it.each(["open", "hijack"])("may be %s", async (mode) => {
    expect(await read(inputModeOf, { input_mode: mode })).toEqual({ mode });
  });

  it.each([" open", "open\n", "OPEN", "", null, 1])("is not %j", async (mode) => {
    expect(await read(inputModeOf, { input_mode: mode })).toEqual([422, "input_mode must be hijack or open"]);
  });
});
