//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The default menu-option pattern, matched in linear time.
 *
 * The reference's pattern is
 * `[<\[\(]([A-Z0-9])[>\]\)]\s+([^<\[\(\n]+?)(?=\s*[<\[\(]|$)`. Backtracking it
 * is cubic in a whitespace run followed by a line the lookahead never accepts,
 * and the text is whatever a remote host printed. Port of the Go package's
 * `screen.menuScan`, which finds the same matches.
 */

/** The start of an option: an opener, the key, a closer. */
const OPTION_HEAD = /[<[(]([A-Z0-9])[>\])]/g;
const OPENERS: ReadonlySet<string> = new Set("<[(");

/**
 * What `\s` and `str.strip` take for whitespace in CPython. ECMAScript's `\s`
 * lacks U+001C to U+001F and U+0085, and adds U+FEFF.
 */
const PY_SPACE_CLASS = "[\\t-\\r\\x1c- \\x85\\xa0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000]";
const PY_SPACE = new RegExp(PY_SPACE_CLASS);
const PY_STRIP = new RegExp(`^${PY_SPACE_CLASS}+`);

/** `str.strip`, whose trailing half must not be a regex: `\s+$` is quadratic. */
function pyStrip(text: string): string {
  let end = text.length;
  while (end > 0 && PY_SPACE.test(text[end - 1] as string)) {
    end -= 1;
  }
  return text.slice(0, end).replace(PY_STRIP, "");
}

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
