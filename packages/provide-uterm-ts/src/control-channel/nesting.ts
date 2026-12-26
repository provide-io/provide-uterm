//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How deep JSON from outside may nest, which is checked before it is parsed. */

/** The most levels of JSON from outside. A control frame has a lower limit of its own. */
export const MAX_JSON_DEPTH = 64;

/** Where the text that begins with the quote at `start` ends, or -1 if it does not. */
function closingQuote(json: string, start: number): number {
  for (let at = json.indexOf('"', start + 1); at !== -1; at = json.indexOf('"', at + 1)) {
    let slashes = 0;
    while (json[at - 1 - slashes] === "\\") {
      slashes += 1;
    }
    if (slashes % 2 === 0) {
      return at;
    }
  }
  return -1;
}

/**
 * Whether objects and arrays stand more than `limit` deep in each other.
 *
 * @param json What may be JSON. Brackets inside its texts do not count.
 */
export function nestsDeeperThan(json: string, limit: number): boolean {
  let depth = 0;
  let at = 0;
  for (let char = json[at]; char !== undefined; char = json[at]) {
    if (char === '"') {
      at = closingQuote(json, at);
      if (at === -1) {
        return false;
      }
    } else if (char === "{" || char === "[") {
      depth += 1;
      if (depth > limit) {
        return true;
      }
    } else if (char === "}" || char === "]") {
      depth -= 1;
    }
    at += 1;
  }
  return false;
}

/**
 * Parse JSON from outside.
 *
 * @throws {SyntaxError} For what is no JSON, and for what nests more than `limit` deep.
 */
export function parseJson(json: string, limit: number = MAX_JSON_DEPTH): unknown {
  if (nestsDeeperThan(json, limit)) {
    throw new SyntaxError(`JSON nests deeper than ${limit}`);
  }
  return JSON.parse(json);
}
