//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it, vi } from "vitest";
import { Unpacked } from "./packing.ts";
import { type Pixels, resample } from "./resample.ts";

const gray = (width: number, height: number, ...values: number[]): Pixels => ({
  width,
  height,
  data: Uint8Array.from(values.flatMap((value) => [value, value, value, 255])),
});

describe("a picture of another size", () => {
  it("asks to be interrupted at each row, of what has to be done only", async () => {
    const pauses = async (width: number, height: number) => {
      const pause = vi.fn(() => undefined);
      const { data } = await resample(gray(3, 2, 1, 2, 3, 4, 5, 6), width, height, pause);
      expect(data).toHaveLength(width * height * 4);
      return pause.mock.calls.length;
    };
    await expect(pauses(3, 2)).resolves.toBe(0);
    // Making it lighter and undoing that take a pause for each row, and so does each direction.
    await expect(pauses(6, 2)).resolves.toBe(2 + 2 + 2);
    await expect(pauses(3, 5)).resolves.toBe(2 + 5 + 5);
    await expect(pauses(1, 5)).resolves.toBe(2 + 2 + 5 + 5);
  });

  it("keeps the colour of a pixel that comes out unseen", async () => {
    const data = Uint8Array.from([0, 0, 0, 79, 0, 0, 0, 1, 255, 0, 0, 50, 0, 0, 0, 255]);
    const { data: wide } = await resample({ width: 4, height: 1, data }, 10, 1, () => undefined);
    // As Pillow has it.
    expect([...wide.subarray(16, 24)]).toEqual([18, 0, 0, 0, 44, 0, 0, 0]);
  });
});

describe("what is packed", () => {
  it("is let go of at the end", () => {
    const cancel = vi.spyOn(ReadableStreamDefaultReader.prototype, "cancel");
    new Unpacked([new Uint8Array(1)], "truncated").end();
    expect(cancel).toHaveBeenCalledOnce();
    cancel.mockRestore();
  });
});
