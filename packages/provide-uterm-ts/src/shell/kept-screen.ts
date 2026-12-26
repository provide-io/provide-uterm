//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a shell showed so far, for whoever comes late.
 *
 * Port of `provide.uterm.shell.terminal._kept_screen`. The shell does not know
 * how large anybody's terminal is. So the output itself is kept, as far as it
 * can still be seen: written to an empty terminal it gives the screen that the
 * others have.
 */

import { CLEAR_SCREEN } from "./output.ts";

/** How many lines are kept: as many as the tallest terminal is expected to show. */
export const KEPT_LINES = 100;

/**
 * The most that is kept, in characters. In a frame each takes six bytes at most
 * ("\u001b"), and the hub takes no message of more than 1 MiB.
 */
export const KEPT_CHARS = 160 * 1024;

const HOME = "\x1b[H";
const COLOR = /\x1b\[[0-9;]*m/g;
const POSITION = /\x1b\[[0-9;]*[Hf]/g;

/** The output since the screen was last empty, without what nobody can see any more. */
export class KeptScreen {
  #text = "";
  /** Where the last output begins if it was a picture, and that without its colors. */
  #picture: { at: number; shape: string } | undefined;

  get text(): string {
    return this.#text;
  }

  /** Take what was just shown. */
  add(output: string): void {
    const cleared = output.lastIndexOf(CLEAR_SCREEN);
    const before = cleared < 0 ? this.#text : "";
    const shown = output.slice(Math.max(cleared, 0));
    const shape = shown.startsWith(HOME) ? shown.replace(COLOR, "") : undefined;
    // A moving picture: each frame covers the one before it.
    const covers = shape !== undefined && cleared < 0 && this.#picture?.shape === shape;
    const at = covers ? (this.#picture as { at: number }).at : before.length;
    const whole = before.slice(0, at) + shown;
    this.#text = stillSeen(whole);
    this.#picture = shape !== undefined && this.#text === whole ? { at, shape } : undefined;
  }
}

/** Where the last so many characters begin, of which none is cut in two. */
function lastOf(text: string, characters: number): number {
  let at = text.length;
  for (let left = characters; left > 0 && at > 0; left -= 1) {
    at -= (text.codePointAt(at - 2) ?? 0) > 0xffff ? 2 : 1;
  }
  return at;
}

/** The text without the lines that scrolled away, and without the first of what is too much. */
function stillSeen(text: string): string {
  let kept = text;
  const from = text.length > KEPT_CHARS ? lastOf(text, KEPT_CHARS) : 0;
  if (from > 0) {
    const line = text.indexOf("\n", from - 1);
    kept = text.slice(line < 0 ? from : line + 1);
  }
  // Only from the last place that was gone to: what comes after it may lie over what was before.
  let start = 0;
  for (const { 0: found, index } of kept.matchAll(POSITION)) {
    start = index + found.length;
  }
  const lines = kept.slice(start).split("\n");
  return lines.length - 1 <= KEPT_LINES ? kept : lines.slice(-KEPT_LINES - 1).join("\n");
}
