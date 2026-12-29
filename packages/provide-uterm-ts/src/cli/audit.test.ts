//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** An audit log, checked from the command line. */

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AuditChain } from "../audit/index.ts";
import { noTerminal } from "../testing/command.ts";
import { VERIFY_USAGE } from "./audit.ts";
import { runUterm } from "./main.ts";

let directory: string;
let path: string;
let head: string;

beforeAll(() => {
  directory = mkdtempSync(join(tmpdir(), "uterm-audit-"));
  path = join(directory, "audit.log");
  const chain = new AuditChain(path);
  for (const action of ["session.create", "session.update", "session.delete"]) {
    chain.append({ action });
  }
  head = chain.head[1];
  const lines = readFileSync(path, "utf8").split("\n");
  writeFileSync(join(directory, "cut.log"), `${lines[0]}\n${lines[2]}\n`);
  writeFileSync(join(directory, "empty.log"), "");
});

afterAll(() => rmSync(directory, { recursive: true, force: true }));

async function run(...argv: string[]) {
  const said: string[] = [];
  const printed: string[] = [];
  const code = await runUterm(["audit", ...argv], {
    env: {},
    say: (line) => said.push(line),
    print: (line) => printed.push(line),
    terminal: noTerminal,
    until: async () => undefined,
  });
  return { code, said, printed };
}

describe("uterm-ts audit verify", () => {
  it("finds a whole log whole, and one that ends where it is said to", async () => {
    const whole = { code: 0, said: [], printed: [`OK: 3 records, head seq=3 hash=${head}`] };
    expect(await run("verify", path)).toEqual(whole);
    expect(await run("verify", path, "--expected-seq", "3", "--expected-hash", head)).toEqual(whole);
    expect((await run("verify", join(directory, "empty.log"))).printed).toEqual([
      "OK: 0 records, head seq=None hash=None",
    ]);
  });

  it("says what is wrong with one that is not", async () => {
    for (const [argv, line] of [
      [[join(directory, "cut.log")], "TAMPERED: non-contiguous sequence at seq=3"],
      [[join(directory, "none.log")], "TAMPERED: audit log not found at seq=None"],
      [[path, "--expected-seq=4", "--expected-hash", head], /^TAMPERED: head mismatch/],
      [[path, "--expected-seq=-1", "--expected-hash", head], /^TAMPERED: head mismatch/],
    ] as const) {
      const { code, said, printed } = await run("verify", ...argv);
      expect([code, said, printed]).toEqual([1, [], [expect.stringMatching(line)]]);
    }
  });

  it("does not call one tampered with that it could not read", async () => {
    const { code, said, printed } = await run("verify", directory);
    expect([code, printed]).toEqual([1, []]);
    expect(said).toEqual([expect.stringContaining(`uterm-ts audit: cannot read ${directory}: EISDIR`)]);
  });

  it.each([
    [[], "an action is needed: verify"],
    [["sign", "x"], "an action is needed: verify"],
    [["verify"], "one PATH is needed"],
    [["verify", "a", "b"], "one PATH is needed"],
    [["verify", "a", "--expected-seq", "1"], "--expected-seq and --expected-hash must be given together"],
    [["verify", "a", "--expected-hash", "h"], "--expected-seq and --expected-hash must be given together"],
    [
      ["verify", "a", "--expected-seq", "1.5", "--expected-hash", "h"],
      '--expected-seq must be a whole number, got "1.5"',
    ],
    [["verify", "a", "--loud"], "Unknown option '--loud'"],
  ])("makes nothing of %j", async (argv, reason) => {
    expect(await run(...argv)).toEqual({ code: 2, said: [expect.stringContaining(reason), VERIFY_USAGE], printed: [] });
  });
});
