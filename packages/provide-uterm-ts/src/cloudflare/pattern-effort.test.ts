//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { compileFilter } from "./guards.ts";
import { effortOf } from "./pattern-effort.ts";

const golden = loadGolden<{
  max_length: number;
  patterns: Array<{ pattern: string; problem?: string; ways?: number; length?: number }>;
}>("cfpatterns_golden.json");

/** Why a pattern is not searched for, or nothing. */
function problemOf(pattern: string): string | undefined {
  try {
    compileFilter(pattern, golden.max_length);
    return undefined;
  } catch (error) {
    return (error as Error).message;
  }
}

describe("how much there is to try of a pattern", () => {
  it.each(golden.patterns.filter(({ ways }) => ways !== undefined))("is counted: $pattern", (row) => {
    const { ways, length } = effortOf(row.pattern);
    expect(length).toBe(row.length);
    expect(ways / (row.ways as number)).toBeCloseTo(1, 9);
  });

  it.each(golden.patterns)("decides whether it is taken: $pattern", ({ pattern, problem }) => {
    expect(problemOf(pattern)).toBe(problem);
  });

  it.each([
    // An escape is one character, however long it is written.
    ["\\cA|\\x4a|\\u004a", { ways: 1, length: 1 }],
    ["(?<who>a)\\k<who>", { ways: 1, length: 3 }],
    ["(\\k<who>|a)(?<who>a)", { ways: 2, length: 4 }],
    ["(\\\n|a)[\\]\n]\n", { ways: 1, length: 4 }],
    ["(?i:a|b)", { ways: 1, length: 2 }],
    ["(?<=a)b(?<!c)", { ways: 1, length: 5 }],
  ])("is counted for what only ECMAScript writes so: %j", (pattern, effort) => {
    expect(effortOf(new RegExp(pattern).source)).toEqual(effort);
  });

  it("is little for what a filter is, whatever it is searched for in", () => {
    const began = performance.now();
    for (const { pattern, problem } of golden.patterns) {
      for (const screen of ["a", "user", " ", "0"]) {
        if (problem === undefined) {
          compileFilter(pattern, golden.max_length).test(screen.repeat(8192 / screen.length));
        }
      }
    }
    expect(performance.now() - began).toBeLessThan(10_000);
  });
});
