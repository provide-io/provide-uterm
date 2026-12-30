//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { expect, it, vi } from "vitest";
import { expectLinear, taken } from "./cpu-time.ts";

function withClock(run: (spend: (micros: number) => void) => void): void {
  let elapsed = 0;
  const clock = vi.spyOn(process, "threadCpuUsage").mockImplementation((previous) => ({
    user: Math.floor(elapsed / 4000) * 4000 - (previous?.user ?? 0),
    system: 0,
  }));
  try {
    run((micros) => {
      elapsed += micros;
    });
  } finally {
    clock.mockRestore();
  }
}

it("measures linear growth when one short call fits between CPU clock ticks", () => {
  withClock((spend) => expectLinear((text) => spend(text.length / 25), "a"));
});

it("still rejects quadratic growth on the same clock", () => {
  withClock((spend) => {
    expect(() => expectLinear((text) => spend(2000 * (text.length / 50000) ** 2), "a")).toThrow();
  });
});

it("bounds the work when the CPU clock never advances", () => {
  withClock(() => {
    const work = vi.fn();
    expect(taken(work, "")).toBe(0);
    expect(work.mock.calls.length).toBeLessThanOrEqual(48);
  });
});
