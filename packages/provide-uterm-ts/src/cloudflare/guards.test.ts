//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { MAX_EXPECT_REGEX_LEN, PromptRegexError } from "../hub/rest-helpers.ts";
import { IGNORECASE, MULTILINE } from "../patterns/index.ts";
import { compileGuard, isExpected } from "./guards.ts";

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
  let compiled: ReturnType<typeof compileGuard>;
  try {
    compiled = compileGuard(pattern);
  } catch (error) {
    const { kind, message } = error as PromptRegexError;
    return { refused: kind, ...(kind === "invalid" ? {} : { error: message }) };
  }
  if (compiled === undefined) {
    return { none: true };
  }
  return { matches: GOLDEN.screens.filter((screen) => compiled.isIn(screen)) };
}

describe("a prompt guard", () => {
  it("is as long as the reference lets it be", () => {
    expect(GOLDEN.max_length).toBe(MAX_EXPECT_REGEX_LEN);
  });

  it.each(GOLDEN.guards)("reads $pattern", (row) => {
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
    expect(refusal("(")).toMatchObject({ kind: "invalid", message: expect.stringMatching(/^invalid expect_regex: ./) });
    // Characters are counted, and not halves of them.
    expect(compileGuard("\u{1f600}".repeat(MAX_EXPECT_REGEX_LEN))?.isIn("")).toBe(false);
  });
});

describe("a screen", () => {
  const pattern = compileGuard("^login: $", IGNORECASE | MULTILINE);
  const screen = (text: string, prompt_id = "login") => ({ screen: text, prompt_detected: { prompt_id } });

  it("is as expected when it has all of it", () => {
    expect(isExpected(undefined, { promptId: "", pattern: undefined })).toBe(false);
    expect(isExpected(screen("x\nLOGIN: "), { promptId: "", pattern })).toBe(true);
    expect(isExpected(screen("x LOGIN: "), { promptId: "", pattern })).toBe(false);
    expect(isExpected(screen("x\nLOGIN: "), { promptId: "login", pattern })).toBe(true);
    expect(isExpected(screen("x\nLOGIN: ", "shell"), { promptId: "login", pattern })).toBe(false);
    expect(isExpected(screen("x"), { promptId: "login", pattern: undefined })).toBe(true);
  });

  it("is looked at where it ends", () => {
    const far = screen(`login: \n${"x".repeat(8192)}`);
    expect(isExpected(far, { promptId: "", pattern })).toBe(false);
    expect(isExpected(screen(`${"x".repeat(8192)}\nlogin: `), { promptId: "", pattern })).toBe(true);
  });
});
