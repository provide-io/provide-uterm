//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { compileExpectRegex, MAX_EXPECT_REGEX_LEN, type PromptRegexError } from "../hub/rest-helpers.ts";
import { type BoundedPattern, compileBounded } from "../patterns/index.ts";
import { loadGolden } from "../testing/golden.ts";

interface Row {
  pattern: string;
  none?: boolean;
  refused?: string;
  error?: string;
  matches?: string[];
}

const guards = loadGolden<{ max_length: number; screens: string[]; guards: Row[] }>("cfguards_golden.json");
const filters = loadGolden<{ max_length: number; patterns: { pattern: string; problem?: string }[] }>(
  "cfpatterns_golden.json",
);

/** What becomes of one pattern. */
function outcome(pattern: string): Omit<Row, "pattern"> {
  let compiled: BoundedPattern | undefined;
  try {
    compiled = compileExpectRegex(pattern, { flags: 0 });
  } catch (error) {
    const { kind, message } = error as PromptRegexError;
    return { refused: kind, ...(kind === "invalid" ? {} : { error: message }) };
  }
  if (compiled === undefined) {
    return { none: true };
  }
  return { matches: guards.screens.filter((screen) => compiled.isAtTheEndOf(screen)) };
}

describe("a prompt guard of the Worker", () => {
  it("is as long as the reference lets it be", () => {
    expect(guards.max_length).toBe(MAX_EXPECT_REGEX_LEN);
  });

  it.each(guards.guards)("reads $pattern", ({ pattern, ...expected }) => {
    expect(outcome(pattern)).toEqual(expected);
  });
});

describe("a filter of the Worker", () => {
  it.each(filters.patterns)("is taken or not: $pattern", ({ pattern, problem }) => {
    const compile = () => compileBounded(pattern, filters.max_length);
    if (problem === undefined) {
      expect(compile).not.toThrow();
    } else {
      expect(compile).toThrow(problem);
    }
  });
});
