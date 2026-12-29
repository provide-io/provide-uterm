//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The default menu-option pattern, matched in linear time.
 *
 * The reference's pattern is
 * `[<\[\(]([A-Z0-9])[>\]\)]\s++([^<\[\(\n]++)(?=\s*+[<\[\(]|$)`, whose possessive
 * repeats keep it linear on whatever a remote host printed. JavaScript has no
 * possessive repeats, and backtracking the pattern without them is cubic in a
 * whitespace run, so this scans by hand. Port of the Go package's
 * `screen.menuScan`, which finds the same matches.
 */

import { PY_SPACE, pyStrip } from "../pycompat/index.ts";

/** The start of an option: an opener, the key, a closer. */
const OPTION_HEAD = /[<[(]([A-Z0-9])[>\])]/g;
const OPENERS: ReadonlySet<string> = new Set("<[(");

/** For every index, the two answers that matching a description needs. */
interface MenuScan {
  /** The first index at or after `p` that a description may not cross. */
  readonly limit: Int32Array;
  /** The first index at or after `p` where the pattern's lookahead holds. */
  readonly lookahead: Int32Array;
}

/** Answer both questions for every index in one backward pass. */
function scanMenu(screen: string): MenuScan {
  const n = screen.length;
  // One past the end as well, so that a description cannot start at the end.
  const limit = new Int32Array(n + 2).fill(n);
  const lookahead = new Int32Array(n + 2).fill(n);
  lookahead[n + 1] = n + 1;
  let openerFollows = false;
  for (let p = n - 1; p >= 0; p -= 1) {
    const char = screen[p] as string;
    const opener = OPENERS.has(char);
    limit[p] = opener || char === "\n" ? p : (limit[p + 1] as number);
    if (!PY_SPACE.test(char)) {
      openerFollows = opener;
    }
    // CPython's `$` also holds just before a final newline.
    const holds = openerFollows || (p === n - 1 && char === "\n");
    lookahead[p] = holds ? p : (lookahead[p + 1] as number);
  }
  return { limit, lookahead };
}

/** The `[key, description]` pairs the default pattern finds in `screen`. */
export function scanMenuOptions(screen: string): Array<[string, string]> {
  const options: Array<[string, string]> = [];
  const { limit, lookahead } = scanMenu(screen);
  OPTION_HEAD.lastIndex = 0;
  for (let head = OPTION_HEAD.exec(screen); head !== null; head = OPTION_HEAD.exec(screen)) {
    const gap = head.index + 3;
    let start = gap;
    while (start < screen.length && PY_SPACE.test(screen[start] as string)) {
      start += 1;
    }
    // Greedy whitespace gives back one character at a time. Runs after
    // different heads never overlap, which keeps the whole scan linear.
    for (; start > gap; start -= 1) {
      const end = lookahead[start + 1] as number;
      if (end <= (limit[start] as number)) {
        const description = pyStrip(screen.slice(start, end));
        if (description !== "") {
          options.push([head[1] as string, description]);
        }
        OPTION_HEAD.lastIndex = end;
        break;
      }
    }
    // With no description the search resumes inside this head, not after it.
    if (start === gap) {
      OPTION_HEAD.lastIndex = head.index + 1;
    }
  }
  return options;
}
