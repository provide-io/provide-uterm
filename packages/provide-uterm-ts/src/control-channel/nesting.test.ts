//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { decodeControl } from "../tunnel/protocol.ts";
import { ControlFrameDecoder, MAX_JSON_DEPTH, nestsDeeperThan, parseJson } from "./index.ts";

/** What the reference makes of each text, and at two of the places where this is asked. */
const GOLDEN = loadGolden<{
  limits: { other: number };
  texts: { name: string; text: string; limit: number; ok: boolean; valid: boolean }[];
  doors: { door: string; before: string; lists: number; after: string; depth: number; result: unknown }[];
}>("jsonnesting_golden.json");

const lists = (depth: number, inside = ""): string => "[".repeat(depth) + inside + "]".repeat(depth);
const objects = (depth: number): string => `${'{"a":'.repeat(depth)}1${"}".repeat(depth)}`;

describe("the nesting of JSON", () => {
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

  it.each(GOLDEN.texts)("is counted as the reference does: $name", ({ text, limit, ok, valid }) => {
    expect(nestsDeeperThan(text, limit)).toBe(!ok);
    const parse = () => parseJson(text, limit);
    if (ok && valid) {
      expect(parse()).toEqual(JSON.parse(text));
    } else {
      expect(parse).toThrow(SyntaxError);
    }
  });

  /** What comes of JSON, or the words of the refusal. */
  const DOORS: Record<string, (json: string) => unknown> = {
    control_frame: (json) => ({
      frames: new ControlFrameDecoder().feed(`\x10\x02${json.length.toString(16).padStart(8, "0")}:${json}`).length,
    }),
    tunnel_control: (json) => ({ type: decodeControl(Buffer.from(json)).type }),
  };
  it.each(GOLDEN.doors.filter(({ door }) => door in DOORS))(
    "is looked at first in a $door with $depth levels",
    ({ door, before, lists: inside, after, result }) => {
      let made: unknown;
      try {
        made = DOORS[door]?.(before + lists(inside) + after);
      } catch (error) {
        made = { error: (error as Error).message };
      }
      expect(made).toEqual(result);
    },
  );

  it.each([5000, 200_000])("is refused at %i levels like what is no JSON", (depth) => {
    for (const json of [lists(depth), objects(depth), "[".repeat(depth)]) {
      expect(() => parseJson(json)).toThrow(new SyntaxError("JSON nests deeper than 64"));
    }
  });

  it("has a limit, which a caller can lower", () => {
    expect(MAX_JSON_DEPTH).toBe(GOLDEN.limits.other);
    expect(JSON.stringify(parseJson(lists(64, "1")))).toBe(lists(64, "1"));
    expect(() => parseJson(lists(65))).toThrow(SyntaxError);
    expect(parseJson("[[1]]", 2)).toEqual([[1]]);
    expect(() => parseJson("[[1]]", 1)).toThrow("JSON nests deeper than 1");
    expect(() => parseJson("[1")).toThrow(SyntaxError);
  });

  it("goes on after a text that is empty", () => {
    expect(nestsDeeperThan('""[[', 1)).toBe(true);
  });

  it("is counted in one pass, whatever a long text holds", () => {
    // Looking at all of it again for each quote would not end within the time of a test. Longer ones do not either
    // where each step is counted, as in a run of the mutation tests.
    for (const part of ["a", '"', "\\", '\\"', "["]) {
      expect(nestsDeeperThan(`[${JSON.stringify(part.repeat(50_000))}]`, 1)).toBe(false);
    }
  });
});
