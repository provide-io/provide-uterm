//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { MAX_EXPECT_REGEX_LEN, PromptRegexError } from "../hub/rest-helpers.ts";
import { compileFilter, compileGuard, FilterError } from "./guards.ts";

interface Row {
  pattern: string;
  none?: boolean;
  refused?: string;
  error?: string;
  matches?: string[];
}

const GOLDEN = JSON.parse(readFileSync(new URL("../../testdata/cfguards_golden.json", import.meta.url), "utf-8")) as {
  max_length: number;
  screens: string[];
  guards: Row[];
};

/** What becomes of one pattern. */
function outcome(pattern: string): Omit<Row, "pattern"> {
  let compiled: RegExp | undefined;
  try {
    compiled = compileGuard(pattern);
  } catch (error) {
    const { kind, message } = error as PromptRegexError;
    return { refused: kind, ...(kind === "invalid" ? {} : { error: message }) };
  }
  if (compiled === undefined) {
    return { none: true };
  }
  return { matches: GOLDEN.screens.filter((screen) => compiled.test(screen)) };
}

/** What CPython reads as a literal, or refuses, and this engine does not. */
const OF_THE_ENGINE = new Set(["{3}", "a{\u0663}"]);

describe("a prompt guard", () => {
  it("is as long as the reference lets it be", () => {
    expect(GOLDEN.max_length).toBe(MAX_EXPECT_REGEX_LEN);
  });

  it.each(GOLDEN.guards.filter(({ pattern }) => !OF_THE_ENGINE.has(pattern)))("reads $pattern", (row) => {
    const { pattern, ...expected } = row;
    expect(outcome(pattern)).toEqual(expected);
  });

  it("says how long it may be, and what is wrong with it", () => {
    const refusal = (pattern: string): unknown => {
      try {
        return compileGuard(pattern);
      } catch (error) {
        return error;
      }
    };
    const long = refusal("a".repeat(MAX_EXPECT_REGEX_LEN + 1));
    expect(long).toBeInstanceOf(PromptRegexError);
    expect(long).toMatchObject({ kind: "too_long", maxLength: MAX_EXPECT_REGEX_LEN });
    // Which is that it repeats nothing, and not that it extends anything.
    expect(refusal("?")).toMatchObject({ message: expect.stringMatching(/^invalid expect_regex: ./) });
    expect(refusal("a{2,10}b+")).toMatchObject({ message: expect.stringContaining("multiple variable-width") });
    expect(compileGuard("(a)?")).toBeInstanceOf(RegExp);
    expect(refusal("(")).toMatchObject({ kind: "invalid", message: expect.stringMatching(/^invalid expect_regex: ./) });
  });
});

describe("a filter", () => {
  it("is found anywhere, as it is written", () => {
    const filter = compileFilter("err|fail", 8);
    expect(["no error", "it failed", "ERR"].map((text) => filter.test(text))).toEqual([true, true, false]);
    expect(filter.test("no error")).toBe(true);
    expect(compileFilter("(?i)err", 200).test("ERR")).toBe(true);
    expect(compileFilter("^b", 200).test("a\nb")).toBe(false);
    expect(compileFilter("(?m)^b", 200).test("a\nb")).toBe(true);
  });

  it.each([
    ["123456789", "longer than 8 characters"],
    ["(a+)+", "may take too long"],
    ["(", "not a valid regex"],
    ["(?x)a", "not a valid regex"],
  ])("is not taken: %s", (pattern, problem) => {
    expect(() => compileFilter(pattern, 8)).toThrow(new FilterError(problem));
  });
});
