//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, expect, it } from "vitest";
import { isLoginAlive, startTicksOf } from "./login-process.ts";

const PROC = mkdtempSync(join(tmpdir(), "u-"));
const AFTER = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 777 20 21";
const STATS: Record<number, string> = {
  7: `7 (sshd) ${AFTER}\n`,
  8: `8 (a ) S 1 (b)  \t) ${AFTER}`,
  9: "9 (sshd) S 1 2",
  10: `10 (sshd) ${AFTER.replace("777", "never")}`,
  11: "",
};

beforeAll(() => {
  for (const [pid, stat] of Object.entries(STATS)) {
    mkdirSync(join(PROC, pid));
    writeFileSync(join(PROC, pid, "stat"), stat);
  }
  // Where a number that is none would lead.
  writeFileSync(join(PROC, "stat"), STATS[7] as string);
});
afterAll(() => rmSync(PROC, { recursive: true }));

it.each([
  [7, 777],
  [8, 777],
  [9, undefined],
  [10, undefined],
  [11, undefined],
  [12, undefined],
  [0, undefined],
  [-1, undefined],
])("process %i began at %s", (pid, ticks) => {
  expect(startTicksOf(pid, PROC)).toBe(ticks);
});

it("tells a login from another process with its number", () => {
  expect(isLoginAlive("pam-ann-capture-7-777", PROC)).toBe(true);
  expect(isLoginAlive("pam-ann-capture-7-776", PROC)).toBe(false);
  expect(isLoginAlive("pam-ann-capture-12-777", PROC)).toBe(false);
  expect(isLoginAlive("one", PROC)).toBe(false);
});

it("asks the system there is", () => {
  // A process that cannot be, on every system.
  expect(startTicksOf(2 ** 31 - 1)).toBeUndefined();
  expect(isLoginAlive(`pam-ann-capture-${2 ** 31 - 1}-1`)).toBe(false);
});
