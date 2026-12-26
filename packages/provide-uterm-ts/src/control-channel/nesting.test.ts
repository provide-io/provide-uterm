//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { MAX_JSON_DEPTH, nestsDeeperThan, parseJson } from "./index.ts";

const lists = (depth: number, inside = ""): string => "[".repeat(depth) + inside + "]".repeat(depth);
const objects = (depth: number): string => `${'{"a":'.repeat(depth)}1${"}".repeat(depth)}`;

const { limits, texts } = loadGolden<{
  limits: { other: number };
  texts: { name: string; text: string; limit: number; ok: boolean; valid: boolean }[];
}>("jsonnesting_golden.json");

describe("the nesting of JSON", () => {
  it("may be as deep as in the reference", () => {
    expect(MAX_JSON_DEPTH).toBe(limits.other);
  });

  it.each(texts)("is counted as in the reference: $name", ({ text, limit, ok, valid }) => {
    expect(nestsDeeperThan(text, limit)).toBe(!ok);
    const parsed = () => parseJson(text, limit);
    if (ok && valid) {
      expect(parsed()).toEqual(JSON.parse(text));
    } else {
      expect(parsed).toThrow(SyntaxError);
    }
  });

  it.each([
    ["no container", "1", 0, false],
    ["nothing", "", 0, false],
    ["a list at the limit", lists(3), 3, false],
    ["a list past it", lists(4), 3, true],
    ["an object at the limit", objects(3), 3, false],
    ["an object past it", objects(4), 3, true],
    ["both in turn", '[{"a":[{}]}]', 3, true],
    ["lists beside each other", "[[],[],[],[]]", 2, false],
    ["objects beside each other", '[{},{},{"a":1},{}]', 2, false],
    ["brackets in a text", '["[[[[", "{{{{", "]]]]"]', 1, false],
    ["brackets in a name", '{"[[[[": 1}', 1, false],
    ["a bracket after a text", '["[", [[]]]', 2, true],
    ["a quote in a text", String.raw`["\"[[[["]`, 1, false],
    ["a backslash at the end of a text", String.raw`["\\", [[]]]`, 2, true],
    ["a quote after a backslash", String.raw`["\\\"[[[["]`, 1, false],
    ["a text without an end", `["${"[".repeat(9)}`, 1, false],
    ["a text without an end, but for a quote in it", String.raw`["\"[[[[`, 1, false],
    ["what is never closed", "[".repeat(9), 8, true],
  ])("is counted before it is parsed: %s", (_name, json, limit, deeper) => {
    expect(nestsDeeperThan(json, limit)).toBe(deeper);
  });

  it.each([5000, 200_000])("is refused at %i levels like what is no JSON", (depth) => {
    for (const json of [lists(depth), objects(depth), "[".repeat(depth)]) {
      expect(() => parseJson(json)).toThrow(new SyntaxError("JSON nests deeper than 64"));
    }
  });

  it("has a limit, which a caller can lower", () => {
    expect(MAX_JSON_DEPTH).toBe(64);
    expect(JSON.stringify(parseJson(lists(64, "1")))).toBe(lists(64, "1"));
    expect(() => parseJson(lists(65))).toThrow(SyntaxError);
    expect(parseJson("[[1]]", 2)).toEqual([[1]]);
    expect(() => parseJson("[[1]]", 1)).toThrow("JSON nests deeper than 1");
    expect(() => parseJson("[1")).toThrow(SyntaxError);
  });

  it("is counted in one pass, whatever a long text holds", () => {
    // Looking at any of it again for each quote would not end within the time of a test.
    for (const part of ["a", '"', "\\", '\\"', "["]) {
      expect(nestsDeeperThan(`[${JSON.stringify(part.repeat(1_000_000))}]`, 1)).toBe(false);
    }
  });
});
