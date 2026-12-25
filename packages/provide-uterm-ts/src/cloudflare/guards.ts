//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The patterns that callers hand over, to be searched for in what a terminal
 * shows.
 *
 * Port of `compile_expect_regex` from
 * `provide.uterm.cloudflare.api.http_routes._shared` and of `compile_filter`
 * from `provide.uterm.cloudflare.api._patterns`.
 *
 * A search cannot be stopped once it is going, and nothing else of the session
 * goes on meanwhile. So a pattern is only taken if it cannot take long.
 */

import { MAX_EXPECT_REGEX_LEN, PromptRegexError } from "../hub/rest-helpers.ts";
import { compilePyPattern, compilePySearch, pyIsDigit } from "../pycompat/index.ts";
import { effortOf } from "./pattern-effort.ts";

/** How often something is repeated, if `text` begins with such a range: `2,` for `{2,}`. */
function rangeOf(text: string): string | undefined {
  const count = /^\{([^,}]*,[^,}]*)\}/.exec(text)?.[1];
  return count?.split(",").every((bound) => bound === "" || pyIsDigit(bound)) ? count : undefined;
}

/** Why a pattern may take long, or nothing. Only one part of it may vary in length. */
function danger(pattern: string): string | undefined {
  let varying = 0;
  let inClass = false;
  let escaped = false;
  let opened = false;
  for (const [index, char] of pattern.split("").entries()) {
    const isFirst = opened;
    opened = false;
    if (escaped) {
      if (char === "g" || pyIsDigit(char)) {
        return "backreferences are not allowed";
      }
      escaped = false;
    } else if (char === "\\") {
      escaped = true;
    } else if (inClass) {
      inClass = char !== "]";
    } else if (char === "[") {
      inClass = true;
    } else if (char === "|") {
      return "alternation is not allowed";
    } else if (isFirst && char === "?") {
      return "regex extensions and lookarounds are not allowed";
    } else {
      opened = char === "(";
      const range = rangeOf(pattern.slice(index));
      if (range?.startsWith(",")) {
        return "counted quantifiers require a lower bound";
      }
      if ("+*?".includes(char) || range !== undefined) {
        varying += 1;
      }
      if (varying > 1) {
        return "multiple variable-width quantifiers are not allowed";
      }
    }
  }
  return undefined;
}

/** A pattern as it is searched for, whatever was searched for before. */
function compile(pattern: string): RegExp {
  const { source, flags } = compilePyPattern(pattern);
  return new RegExp(source, flags.replace("g", ""));
}

/**
 * The pattern that a caller waits for on the screen. An empty one is none.
 *
 * @throws {PromptRegexError} When it is too long, may take long, or is no pattern.
 */
export function compileGuard(pattern: string): RegExp | undefined {
  if (pattern === "") {
    return undefined;
  }
  const refuse = (message: string, kind: PromptRegexError["kind"]) =>
    new PromptRegexError(message, kind, MAX_EXPECT_REGEX_LEN);
  if (pattern.length > MAX_EXPECT_REGEX_LEN) {
    throw refuse("expect_regex too long", "too_long");
  }
  const reason = danger(pattern);
  if (reason !== undefined) {
    throw refuse(`unsafe expect_regex: ${reason}`, "unsafe");
  }
  try {
    return compilePySearch(pattern, { ignoreCase: true });
  } catch (error) {
    throw refuse(`invalid expect_regex: ${(error as Error).message}`, "invalid");
  }
}

/** In how many ways a filter may be tried from one place on. It is tried from every place of the screen. */
const MAX_WAYS = 10_000;

/** That a pattern is not searched for, and why. */
export class FilterError extends Error {}

/**
 * The pattern that events are chosen by.
 *
 * @throws {FilterError} When it is too long, may take long, or is no pattern.
 */
export function compileFilter(pattern: string, maxLength: number): RegExp {
  if (pattern.length > maxLength) {
    throw new FilterError(`longer than ${maxLength} characters`);
  }
  let filter: RegExp;
  try {
    filter = compile(pattern);
  } catch {
    throw new FilterError("not a valid regex");
  }
  const { ways, length } = effortOf(filter.source);
  if (ways > MAX_WAYS || length > MAX_WAYS) {
    throw new FilterError("may take too long");
  }
  return filter;
}
