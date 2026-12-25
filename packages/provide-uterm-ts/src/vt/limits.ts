//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Caps on state that terminal output can grow.
 *
 * pyte has none; real programs stay far below all of them, so output within
 * them renders identically. The numbers are the Go port's. Its fourth, on OSC
 * text, has no counterpart here because the stream never stores that text.
 */

import { nfc } from "./normalize.ts";

/** The most cursors DECSC keeps; the oldest is dropped. */
export const MAX_SAVEPOINTS = 1024;
/** The most parameters one control sequence keeps. */
export const MAX_CSI_PARAMS = 4096;
/** The largest value a parameter has, as the reference clamps it. */
export const MAX_CSI_PARAM = 9999;
/**
 * The most combining-mark text on one cell, in UTF-8 bytes. Each mark
 * renormalizes the cell, so an uncapped pile is also quadratic.
 */
export const MAX_COMBINING_BYTES = 256;

/** Clamp `value` into `[low, high]`. */
export function clamp(value: number, low: number, high: number): number {
  return Math.min(Math.max(value, low), high);
}

/** Push onto a stack that holds `max`, dropping the oldest once it is full. */
export function pushCapped<T>(stack: T[], item: T, max: number): void {
  if (stack.length === max) {
    stack.shift();
  }
  stack.push(item);
}

/** A cell's text with `mark` joined to it, or unchanged when it is full. */
export function joinMark(data: string, mark: string): string {
  // The first character is what the marks sit on; an astral one is two units.
  const marks = data.slice((data.codePointAt(0) ?? 0) > 0xffff ? 2 : 1) + mark;
  return Buffer.byteLength(marks, "utf-8") > MAX_COMBINING_BYTES ? data : nfc(data + mark);
}
