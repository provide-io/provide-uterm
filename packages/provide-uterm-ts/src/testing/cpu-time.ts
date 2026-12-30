//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How long a pattern works on a text.
 *
 * In the time of the thread and not of the clock, which on a busy machine also
 * counts what others do.
 */

import { expect } from "vitest";

/** The most that anything of these lengths may take. */
export const MOST_MS = 2_000;
const SHORT = 50_000;
/** Four times the text. It takes sixteen times as long if every beginning reads all the rest. */
const LONG = 4 * SHORT;
const MOST_TIMES = 8;
/** Below this, what is measured is the engine getting ready. */
const NOTHING_MS = 5;

/** The least of a few, in milliseconds. */
export function taken(work: (text: string) => unknown, text: string): number {
  const once = (): number => {
    const before = process.threadCpuUsage();
    // A short call can fit between CPU clock ticks. Measure a bounded batch
    // against the same start time and keep both limits in milliseconds per call.
    let calls = 0;
    let elapsed: number;
    do {
      work(text);
      calls++;
      const { user, system } = process.threadCpuUsage(before);
      elapsed = (user + system) / 1000;
    } while (elapsed < NOTHING_MS && calls < 16);
    return elapsed / calls;
  };
  return Math.min(once(), once(), once());
}

/** Fail unless the time grows with a text that says the same thing again and again, and not faster. */
export function expectLinear(work: (text: string) => unknown, again: string, begin = ""): void {
  const of = (length: number) => taken(work, begin + again.repeat(length / again.length));
  const [long, short] = [of(LONG), of(SHORT)];
  expect(long).toBeLessThan(MOST_MS);
  expect(long).toBeLessThan(MOST_TIMES * short + NOTHING_MS);
}
