//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The patterns that callers hand over, to be searched for in what a terminal
 * shows.
 *
 * Port of `compile_expect_regex` from
 * `provide.uterm.cloudflare.api.http_routes._shared`.
 *
 * A search cannot be stopped once it is going, and nothing else of the session
 * goes on meanwhile. So a pattern is only taken if it cannot take long.
 */

import { validatePatternSafety } from "../hub/pattern-safety.ts";
import { MAX_EXPECT_REGEX_LEN, PromptRegexError } from "../hub/rest-helpers.ts";
import { compilePyPattern, pyIsDigit } from "../pycompat/index.ts";

/** What is inside the braces at `start`, if it says how often something is repeated. */
function countAt(pattern: string, start: number): string | undefined {
  const end = pattern.indexOf("}", start);
  const body = pattern.slice(start + 1, end);
  const bounds = body.split(",");
  const counted = end !== -1 && body !== "" && bounds.length <= 2;
  return counted && bounds.every((bound) => bound === "" || pyIsDigit(bound)) ? body : undefined;
}

/** Why a pattern may take long, or nothing. Only one part of it may vary in length. */
function danger(pattern: string): string | undefined {
  let varying = 0;
  let inClass = false;
  for (let index = 0; index < pattern.length; index += 1) {
    const char = pattern[index] as string;
    if (char === "\\") {
      index += 1;
      const escaped = pattern[index] ?? "";
      if (escaped === "g" || pyIsDigit(escaped)) {
        return "backreferences are not allowed";
      }
    } else if (inClass) {
      inClass = char !== "]";
    } else if (char === "[") {
      inClass = true;
    } else if (char === "|") {
      return "alternation is not allowed";
    } else if (char === "(" && pattern[index + 1] === "?") {
      return "regex extensions and lookarounds are not allowed";
    } else {
      const count = char === "{" ? countAt(pattern, index) : undefined;
      if (count?.startsWith(",")) {
        return "counted quantifiers require a lower bound";
      }
      if ("+*?".includes(char) || count?.includes(",")) {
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
    return compile(pattern);
  } catch (error) {
    throw refuse(`invalid expect_regex: ${(error as Error).message}`, "invalid");
  }
}

/**
 * The pattern that events are chosen by, or nothing if it cannot be used.
 *
 * What the hosted server takes there is taken here: alternatives, but nothing
 * repeated that repeats or has alternatives in it.
 */
export function compileFilter(pattern: string, maxLength: number): RegExp | undefined {
  if (pattern.length > maxLength) {
    return undefined;
  }
  try {
    validatePatternSafety(pattern);
    return compile(pattern);
  } catch {
    return undefined;
  }
}
