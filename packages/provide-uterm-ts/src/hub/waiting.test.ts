//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How much waits for one browser. */

import { describe, expect, it } from "vitest";
import { MAX_WAITING_CHARS, Waiting } from "./waiting.ts";

const output = (chars: number) => ({ frame: `output ${chars}`, chars, output: true });
const control = (chars: number) => ({ frame: `control ${chars}`, chars, output: false });

describe("the frames that wait", () => {
  it("are as many as fit, to the last character", () => {
    const waiting = new Waiting<string>();
    expect(waiting.keep(output(MAX_WAITING_CHARS - 1))).toBe(true);
    expect(waiting.keep(output(1))).toBe(true);
    expect([waiting.length, waiting.chars, waiting.missed]).toEqual([2, MAX_WAITING_CHARS, false]);
    expect(waiting.keep(output(1))).toBe(true);
    expect([waiting.length, waiting.chars, waiting.missed]).toEqual([0, 0, true]);
  });

  it("are no output after some was lost, for the screen makes up for all of it", () => {
    const waiting = new Waiting<string>();
    waiting.keep(control(MAX_WAITING_CHARS));
    expect(waiting.keep(output(1))).toBe(true);
    expect([waiting.length, waiting.missed]).toEqual([1, true]);
    waiting.take();
    expect(waiting.keep(output(1))).toBe(true);
    expect(waiting.length).toBe(0);
    expect(waiting.keep(control(MAX_WAITING_CHARS))).toBe(true);
    expect(waiting.keep(control(1))).toBe(false);
  });

  it("make room as they are taken, the oldest first", () => {
    const waiting = new Waiting<string>();
    waiting.keep(output(5));
    waiting.keep(control(3));
    expect([waiting.take(), waiting.chars]).toEqual(["output 5", 3]);
    expect([waiting.take(), waiting.chars]).toEqual(["control 3", 0]);
    expect([waiting.take(), waiting.chars]).toEqual([undefined, 0]);
  });
});
