//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it } from "vitest";
import { loadSpec } from "../testing/golden.ts";
import { LocalOverlay } from "./index.ts";

const spec = loadSpec<{
  prompt: string;
  cols: number;
  draw: string;
  repaint: string;
  invalid: [string, number][];
  cases: { name: string; hex: (string | null)[]; key: string | null }[];
}>("local_overlay.json");

it("rejects unsafe or clipped prompts", () => {
  for (const [text, cols] of spec.invalid) expect(() => new LocalOverlay(text, cols)).toThrow(RangeError);
  expect(() => new LocalOverlay("\ud800", 80)).toThrow(RangeError);
  expect(() => new LocalOverlay("y", 5.5)).toThrow(RangeError);
  expect(new LocalOverlay("👋", 3).draw()).toContain("👋");
});

it.each(spec.cases)("$name", ({ key, hex }) => {
  const overlay = new LocalOverlay(spec.prompt, spec.cols);
  hex.forEach((chunk, index) => {
    expect(overlay.draw()).toBe(spec.draw);
    const event = chunk === null ? overlay.cancel() : overlay.feed(Buffer.from(chunk, "hex"));
    if (index + 1 < hex.length) expect(event).toEqual({ kind: "pending", key: null });
    else expect(event).toEqual({ kind: key === null ? "cancelled" : "key", key });
  });
  expect(overlay.draw()).toBe("");
  expect(overlay.feed(Buffer.from("y")).kind).toBe("cancelled");
  expect(overlay.restore(spec.repaint)).toBe(spec.repaint);
  expect(overlay.restore("stale")).toBe("");
});
