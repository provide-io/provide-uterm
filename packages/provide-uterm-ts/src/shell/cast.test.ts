//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What becomes of a recording's odd lines, beyond the reference's rows. */

import { describe, expect, it } from "vitest";
import { CLEAR_SCREEN, cast, castFrames, errorMsg, MAX_CAST_FRAMES, PROMPT } from "./index.ts";

const HEADER = '{"version": 2}';
const frames = (...lines: string[]) => castFrames(new TextEncoder().encode(lines.join("\n")), 1);

describe("a recording", () => {
  it.each([
    ['{"version": 2.0}', undefined],
    ['{"version": 2.5}', "unsupported asciicast version: 2.5"],
    ['{"version": "2"}', "unsupported asciicast version: 2"],
    ['{"version": true}', "unsupported asciicast version: True"],
    ['{"version": 1.0}', "unsupported asciicast version: "],
    ["3.0", "invalid cast header: header is not an object"],
    ["12345678901234567890", "invalid cast header: header is not an object"],
    ["null", "invalid cast header: header is not an object"],
    ["7", "invalid cast header: header is not an object"],
    ["{", "invalid cast header: Expected property name"],
    [`\ufeff${HEADER}`, "invalid cast header: Unexpected token"],
    [`${"[".repeat(65)}`, "invalid cast header: JSON nests deeper than 64"],
  ])("with the header %s", async (header, said) => {
    const read = frames(header, '[0, "o", "a"]');
    await (said === undefined
      ? expect(read).resolves.toEqual([CLEAR_SCREEN, "a"])
      : expect(read).rejects.toThrow(said));
  });

  it.each([
    ["true", 1],
    ["2.0", 2],
    ['" 1.5 "', 1],
    ['"1e0"', 1],
    ['"soon"', undefined],
    ['"nan"', undefined],
    ["null", undefined],
    ["[1]", undefined],
  ])("with an event at %s", async (at, second) => {
    const played = await frames(HEADER, '[0, "o", "a"]', `[${at}, "o", "b"]`);
    expect(played.indexOf("b")).toBe(second === undefined ? -1 : second + 1);
  });

  it("takes a far number for one", async () => {
    await expect(frames(HEADER, '[12345678901234567890, "o", "a"]')).rejects.toThrow("cast file is too long");
  });

  it("is as long as may be, and no longer", async () => {
    expect(await frames(HEADER, `[${MAX_CAST_FRAMES - 1}, "o", "a"]`)).toEqual([CLEAR_SCREEN, "a"]);
    await expect(frames(HEADER, `[${MAX_CAST_FRAMES}, "o", "a"]`)).rejects.toThrow(
      `cast file is too long (more than ${MAX_CAST_FRAMES} frames)`,
    );
  });

  it("has no size and no colours to say", async () => {
    expect(await cast("--cols 5 http://web.example/")).toEqual([`${errorMsg("unknown flag: --cols")}${PROMPT}`]);
  });

  it.each([['{"0": 0, "1": "o", "2": "b"}'], ['[0, "o"]'], ['[0, "i", "b"]'], ['"o"']])(
    "skips what is no output: %s",
    async (line) => {
      expect(await frames(HEADER, '[0, "o", "a"]', line)).toEqual([CLEAR_SCREEN, "a"]);
    },
  );

  it("skips a line that nests deeper than 64 levels", async () => {
    const event = (levels: number) => `[0, "o", "b", ${"[".repeat(levels - 1)}${"]".repeat(levels - 1)}]`;
    expect(await frames(HEADER, '[0, "o", "a"]', event(64))).toEqual([CLEAR_SCREEN, "ab"]);
    for (const levels of [65, 5000, 200_000]) {
      expect(await frames(HEADER, '[0, "o", "a"]', event(levels))).toEqual([CLEAR_SCREEN, "a"]);
    }
  });

  it("writes what is no text as the reference does", async () => {
    expect(await frames(HEADER, '[0, "o", null]')).toEqual([CLEAR_SCREEN, "None"]);
  });

  it("lets others in between", async () => {
    let asked = 0;
    const pause = () => {
      asked += 1;
      return undefined;
    };
    await castFrames(new TextEncoder().encode(`${HEADER}\n[0, "o", "a"]\nx\n`), 1, pause);
    expect(asked).toBe(2);
  });
});
