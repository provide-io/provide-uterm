//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { answered, CommandError, parseFlags } from "./index.ts";

const NONE = { mode: "truecolor", cols: 80, rows: 24, fps: undefined, loop: false, url: "u" };

describe("a command's line", () => {
  it.each<[string, object]>([
    ["u", {}],
    ["  v \t u ", {}],
    ["--mode 256 u", { mode: "256" }],
    ["u --mode 16", { mode: "16" }],
    ["--cols 1000 --rows 500 u", { cols: 1000, rows: 500 }],
    ["--cols 007 --rows 1 u", { cols: 7, rows: 1 }],
    ["--fps 5. --loop u", { fps: 5, loop: true }],
  ])("%s", (line, said) => {
    expect(parseFlags(line, "usage", true)).toEqual({ ...NONE, ...said });
  });

  it.each([
    ["", true, "usage: play <url>"],
    ["--loop", false, "usage: play <url>"],
    ["--mode 8 u", true, "unknown mode '8' (use truecolor, 256, or 16)"],
    ["--mode toString u", true, "unknown mode 'toString' (use truecolor, 256, or 16)"],
    ["--mode 16 u", false, "unknown flag: --mode"],
    ["--cols 5 u", false, "unknown flag: --cols"],
    ["u --mode", true, "unknown flag: --mode"],
  ])("%s, which it cannot be", (line, sized, said) => {
    expect(() => parseFlags(line, "play <url>", sized)).toThrow(new CommandError(said));
  });
});

it("a fault of the command's own is not for whoever typed it", async () => {
  await expect(answered(() => Promise.reject(new TypeError("no")))).rejects.toThrow(TypeError);
});
